//! GPU nonce search through wgpu on Vulkan (feature `gpu`): `SHA256d` of the 120-byte header
//! ([HASH-3]) with a 64-bit nonce, one nonce per GPU invocation.
//!
//! The CPU computes the midstate of header bytes 0..64 and the second message block; the
//! kernel (`sha256d.wgsl`) does the rest. Hits are re-hashed on the CPU before use
//! (`search::verify`), so a wrong result from a driver costs time, never a bad share, and
//! [`Gpu::open`] refuses a device whose digests differ from the CPU's.
//! [`kernel_model`] is the kernel's arithmetic on the CPU, word for word, so the parameter
//! layout and byte order are tested without a GPU; a test runs the generated compression
//! function's text itself against `sha2`.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::mpsc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use sha2::block_api::compress256;

use crate::hasher::{HEADER_LEN, HeaderHasher};
use crate::search::{Hit, MAX_HITS, Outcome, Search, verify};

/// The kernel source without its `compress` function.
const TEMPLATE: &str = include_str!("sha256d.wgsl");

/// SHA-256 round constants (FIPS 180-4 §4.2.2).
const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// The WGSL `compress` function, unrolled: no arrays indexed at run time, which GPU
/// compilers otherwise keep in slow memory.
fn compress_wgsl() -> String {
    use std::fmt::Write as _;
    let mut s = String::from(
        "fn compress(state: ptr<function, array<u32, 8>>, block: ptr<function, array<u32, 16>>) {\n",
    );
    for i in 0..16 {
        let _ = writeln!(s, "    let w{i} = (*block)[{i}];");
    }
    for i in 16..64 {
        let _ = writeln!(
            s,
            "    let w{i} = ssig1(w{}) + w{} + ssig0(w{}) + w{};",
            i - 2,
            i - 7,
            i - 15,
            i - 16
        );
    }
    for (i, r) in ["a", "b", "c", "d", "e", "f", "g", "h"].iter().enumerate() {
        let _ = writeln!(s, "    var {r} = (*state)[{i}];");
    }
    for (i, k) in K.iter().enumerate() {
        let _ = writeln!(
            s,
            "    {{ let t1 = h + bsig1(e) + ch(e, f, g) + {k:#010x}u + w{i}; \
             let t2 = bsig0(a) + maj(a, b, c); \
             h = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2; }}"
        );
    }
    for (i, r) in ["a", "b", "c", "d", "e", "f", "g", "h"].iter().enumerate() {
        let _ = writeln!(s, "    (*state)[{i}] = (*state)[{i}] + {r};");
    }
    s.push_str("}\n");
    s
}

/// The kernel source.
pub fn shader() -> String {
    TEMPLATE.replace("// @COMPRESS@", &compress_wgsl())
}
/// Invocations per workgroup (the kernel's `@workgroup_size`).
const WORKGROUP: u64 = 256;
/// Workgroups per dispatch row; more rows are used past this.
const MAX_X: u64 = 4096;
/// Default nonces per dispatch.
pub const DEFAULT_BATCH: u64 = 1 << 24;
/// Most nonces one [`Gpu::digests`] call covers.
pub const MAX_DIGESTS: u32 = 1 << 16;
/// Hit slots per dispatch.
const SLOTS: u64 = MAX_HITS as u64;
/// Seed of the self-check [`Gpu::open`] runs.
const SELF_CHECK_SEED: u64 = 0x4c54_525f_4750_5521;

/// One dispatch over `count` nonces from `start`: how many met the target, and the ones the
/// kernel stored (at most its slots, in no particular order).
pub type Dispatch<'a> = dyn FnMut(u64, u64) -> Result<(u64, Vec<u64>), String> + 'a;

/// Every nonce the kernel reports in `start .. start + n`, into `out`, even when more meet the
/// target than a dispatch has slots: such a range is searched again in two halves. Stops once
/// `out` holds `want` nonces; returns how many nonces from `start` were covered completely.
fn collect(
    dispatch: &mut Dispatch<'_>,
    start: u64,
    n: u64,
    want: usize,
    out: &mut Vec<u64>,
) -> Result<u64, String> {
    let (reported, nonces) = dispatch(start, n)?;
    if reported <= SLOTS || n < 2 {
        out.extend(nonces);
        return Ok(n);
    }
    let half = n / 2;
    let left = collect(dispatch, start, half, want, out)?;
    if out.len() >= want {
        return Ok(left);
    }
    Ok(left + collect(dispatch, start + half, n - half, want, out)?)
}

/// A search of `start .. start + n` through `dispatch`, every nonce confirmed by `confirm`:
/// at most `limit` hits (1 ..= [`MAX_HITS`]), the lowest nonces first, and `tried` up to the
/// last one returned when more were found, so a later call resumes there and no share or block
/// in a dispatch is lost.
pub fn search_all(
    dispatch: &mut Dispatch<'_>,
    confirm: &mut dyn FnMut(u64) -> Option<Hit>,
    start: u64,
    n: u64,
    limit: usize,
) -> Result<Outcome, String> {
    let want = limit.clamp(1, MAX_HITS);
    let mut nonces = Vec::new();
    let covered = collect(dispatch, start, n, want, &mut nonces)?;
    let mut hits: Vec<Hit> = nonces.into_iter().filter_map(&mut *confirm).collect();
    hits.sort_unstable_by_key(|h| h.nonce);
    hits.dedup_by_key(|h| h.nonce);
    let tried = if hits.len() > want {
        hits.truncate(want);
        hits.last().map_or(covered, |h| h.nonce - start + 1)
    } else {
        covered
    };
    Ok(Outcome { hits, tried })
}

/// Parameter words shared with the kernel.
pub mod layout {
    /// Midstate, 8 words.
    pub const MID: usize = 0;
    /// Second block, 16 big-endian words.
    pub const TAIL: usize = 8;
    /// Target, 8 big-endian words, most significant first.
    pub const TARGET: usize = 24;
    /// First nonce, low half.
    pub const START_LO: usize = 32;
    /// First nonce, high half.
    pub const START_HI: usize = 33;
    /// Nonces in this dispatch.
    pub const COUNT: usize = 34;
    /// Hit slots.
    pub const MAX_HITS: usize = 35;
    /// Total words.
    pub const LEN: usize = 36;
}

/// The kernel's parameters for `header` (nonce field ignored), nonces `start ..
/// start + count`, `target` (big-endian bytes).
pub fn params(
    header: &[u8; HEADER_LEN],
    start: u64,
    count: u32,
    target: &[u8; 32],
) -> [u32; layout::LEN] {
    let h = HeaderHasher::new(header);
    let mut p = [0u32; layout::LEN];
    for (dst, src) in p.iter_mut().skip(layout::MID).zip(h.midstate()) {
        *dst = src;
    }
    for (dst, src) in p.iter_mut().skip(layout::TAIL).zip(h.tail_words()) {
        *dst = src;
    }
    for (dst, chunk) in p
        .iter_mut()
        .skip(layout::TARGET)
        .zip(target.as_chunks::<4>().0)
    {
        *dst = u32::from_be_bytes(*chunk);
    }
    let [lo, hi] = split(start);
    let words = [
        (layout::START_LO, lo),
        (layout::START_HI, hi),
        (layout::COUNT, count),
        (layout::MAX_HITS, u32::try_from(MAX_HITS).unwrap_or(16)),
    ];
    for (at, v) in words {
        if let Some(slot) = p.get_mut(at) {
            *slot = v;
        }
    }
    p
}

fn split(n: u64) -> [u32; 2] {
    let b = n.to_le_bytes();
    let (lo, hi) = b.split_at(4);
    [
        u32::from_le_bytes(lo.try_into().unwrap_or_default()),
        u32::from_le_bytes(hi.try_into().unwrap_or_default()),
    ]
}

fn word(p: &[u32; layout::LEN], at: usize) -> u32 {
    p.get(at).copied().unwrap_or(0)
}

fn words_to_block(w: &[u32]) -> [u8; 64] {
    let mut b = [0u8; 64];
    for (chunk, x) in b.as_chunks_mut::<4>().0.iter_mut().zip(w) {
        *chunk = x.to_be_bytes();
    }
    b
}

/// What the kernel computes for invocation `idx`, on the CPU: the nonce and the digest words
/// (big-endian, most significant first). Mirrors `nonce_lo`, `nonce_hi` and `sha256d` in
/// `sha256d.wgsl`.
pub fn kernel_model(p: &[u32; layout::LEN], idx: u32) -> (u64, [u32; 8]) {
    let lo = word(p, layout::START_LO).wrapping_add(idx);
    let hi = word(p, layout::START_HI).wrapping_add(u32::from(lo < word(p, layout::START_LO)));
    let mut st = [0u32; 8];
    for (i, s) in st.iter_mut().enumerate() {
        *s = word(p, layout::MID + i);
    }
    let mut blk = [0u32; 16];
    for (i, b) in blk.iter_mut().enumerate() {
        *b = word(p, layout::TAIL + i);
    }
    let [.., w12, w13, _, _] = &mut blk;
    *w12 = lo.swap_bytes();
    *w13 = hi.swap_bytes();
    compress256(&mut st, &[words_to_block(&blk)]);
    let mut pad = [0u32; 16];
    if let Some(last) = pad.last_mut() {
        *last = 960;
    }
    compress256(&mut st, &[words_to_block(&pad)]);
    let mut second = [0u32; 16];
    for (d, s) in second.iter_mut().zip(st) {
        *d = s;
    }
    let [.., w8, _, _, _, _, _, _, w15] = &mut second;
    *w8 = 0x8000_0000;
    *w15 = 256;
    let mut out = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    compress256(&mut out, &[words_to_block(&second)]);
    (u64::from(lo) | (u64::from(hi) << 32), out)
}

/// Digest words to bytes.
pub fn digest_bytes(w: &[u32; 8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (chunk, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(w) {
        *chunk = x.to_be_bytes();
    }
    out
}

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Run a future to completion on this thread (wgpu's futures need no reactor).
fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

fn instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    })
}

/// A Vulkan device as wgpu reports it.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    /// Index for `--gpu-device`.
    pub index: usize,
    /// Device name.
    pub name: String,
    /// Driver name and version.
    pub driver: String,
    /// Integrated, discrete, CPU (a software renderer) …
    pub kind: String,
    /// False for software renderers (llvmpipe): never worth mining on.
    pub hardware: bool,
}

/// The Vulkan devices this machine offers.
pub fn devices() -> Vec<DeviceInfo> {
    block_on(instance().enumerate_adapters(wgpu::Backends::VULKAN))
        .iter()
        .enumerate()
        .map(|(index, a)| {
            let i = a.get_info();
            DeviceInfo {
                index,
                name: i.name,
                driver: format!("{} {}", i.driver, i.driver_info).trim().to_owned(),
                kind: format!("{:?}", i.device_type),
                hardware: !matches!(i.device_type, wgpu::DeviceType::Cpu),
            }
        })
        .collect()
}

/// One GPU, ready to search.
pub struct Gpu {
    name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    search: wgpu::ComputePipeline,
    digest: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
    params: wgpu::Buffer,
    hits: wgpu::Buffer,
    digests: wgpu::Buffer,
    readback: wgpu::Buffer,
    batch: u64,
    /// Hits the CPU did not confirm.
    pub mismatches: u64,
}

const HITS_BYTES: u64 = 4 * (1 + 2 * MAX_HITS as u64);
const DIGEST_BYTES: u64 = 32 * MAX_DIGESTS as u64;

fn u32s_to_bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// The kernel's buffers and their bind group.
struct Buffers {
    params: wgpu::Buffer,
    hits: wgpu::Buffer,
    digests: wgpu::Buffer,
    readback: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

impl Buffers {
    fn new(device: &wgpu::Device, bgl: &wgpu::BindGroupLayout) -> Self {
        use wgpu::BufferUsages as U;
        let buffer = |label: &str, size: u64, usage: U| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let params = buffer("params", 4 * layout::LEN as u64, U::STORAGE | U::COPY_DST);
        let hits = buffer("hits", HITS_BYTES, U::STORAGE | U::COPY_SRC | U::COPY_DST);
        let digests = buffer("digests", DIGEST_BYTES, U::STORAGE | U::COPY_SRC);
        let readback = buffer("readback", DIGEST_BYTES, U::MAP_READ | U::COPY_DST);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sha256d"),
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: hits.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: digests.as_entire_binding(),
                },
            ],
        });
        Self {
            params,
            hits,
            digests,
            readback,
            bind,
        }
    }
}

impl Gpu {
    /// Open device `index` of [`devices`]; one dispatch covers `batch` nonces.
    pub fn open(index: usize, batch: u64) -> Result<Self, String> {
        let adapter = block_on(instance().enumerate_adapters(wgpu::Backends::VULKAN))
            .into_iter()
            .nth(index)
            .ok_or_else(|| format!("no Vulkan device {index} (see --gpu-list)"))?;
        let info = adapter.get_info();
        let name = format!("{} ({})", info.name, info.driver);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("ltr-miner"),
            required_limits: wgpu::Limits::downlevel_defaults(),
            ..Default::default()
        }))
        .map_err(|e| format!("{name}: {e}"))?;
        {
            let name = name.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                tracing::error!(gpu = %name, error = %e, "GPU error");
            }));
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sha256d"),
            source: wgpu::ShaderSource::Wgsl(shader().into()),
        });
        let entry = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sha256d"),
            entries: &[entry(0, true), entry(1, false), entry(2, false)],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sha256d"),
            bind_group_layouts: &[Some(&bgl)],
            ..Default::default()
        });
        let pipeline = |entry_point: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let search = pipeline("search");
        let digest = pipeline("digest");
        let Buffers {
            params,
            hits,
            digests,
            readback,
            bind,
        } = Buffers::new(&device, &bgl);
        if let Some(e) = block_on(scope.pop()) {
            return Err(format!("{name}: cannot build the kernel: {e}"));
        }
        let mut gpu = Self {
            name,
            device,
            queue,
            search,
            digest,
            bind,
            params,
            hits,
            digests,
            readback,
            batch: batch.clamp(WORKGROUP, u64::from(u32::MAX)),
            mismatches: 0,
        };
        // A device whose digests differ from the CPU's (a kernel bug, a driver miscompiling
        // the straight-line shader) would show its full hash rate and find nothing: refuse it.
        // 4,096 digests, one range across the nonce's 2^32 boundary, and a planted hit.
        verify_against_cpu(&mut gpu, 2, 2048, SELF_CHECK_SEED)
            .map_err(|e| format!("self-check against the CPU failed, device not used: {e}"))?;
        gpu.mismatches = 0;
        Ok(gpu)
    }

    /// One search dispatch over `count` (at most `batch`) nonces from `start`.
    fn dispatch(
        &self,
        header: &[u8; HEADER_LEN],
        start: u64,
        count: u64,
        target: &[u8; 32],
    ) -> Result<(u64, Vec<u64>), String> {
        let n = u32::try_from(count).map_err(|_| "dispatch too large")?;
        let p = params(header, start, n, target);
        let words = self.run(&self.search, &p, n, &self.hits, HITS_BYTES)?;
        let reported = u64::from(words.first().copied().unwrap_or(0));
        let stored = usize::try_from(reported.min(SLOTS)).unwrap_or(MAX_HITS);
        let nonces = words
            .get(1..)
            .unwrap_or_default()
            .as_chunks::<2>()
            .0
            .iter()
            .take(stored)
            .map(|&[lo, hi]| u64::from(lo) | (u64::from(hi) << 32))
            .collect();
        Ok((reported, nonces))
    }

    /// Dispatch `pipeline` over `count` invocations, then copy `bytes` of `src` back.
    fn run(
        &self,
        pipeline: &wgpu::ComputePipeline,
        p: &[u32; layout::LEN],
        count: u32,
        src: &wgpu::Buffer,
        bytes: u64,
    ) -> Result<Vec<u32>, String> {
        self.queue.write_buffer(&self.params, 0, &u32s_to_bytes(p));
        self.queue.write_buffer(&self.hits, 0, &[0u8; 4]);
        let groups = u64::from(count).div_ceil(WORKGROUP).max(1);
        let x = groups.min(MAX_X);
        let y = groups.div_ceil(x);
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("sha256d"),
            });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.dispatch_workgroups(
                u32::try_from(x).map_err(|_| "dispatch too large")?,
                u32::try_from(y).map_err(|_| "dispatch too large")?,
                1,
            );
        }
        enc.copy_buffer_to_buffer(src, 0, &self.readback, 0, bytes);
        let submission = self.queue.submit([enc.finish()]);
        let slice = self.readback.slice(..bytes);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: submission,
                timeout: Some(Duration::from_secs(30)),
            })
            .map_err(|e| format!("{}: {e}", self.name))?;
        rx.recv_timeout(Duration::from_secs(30))
            .map_err(|_| format!("{}: the result never arrived", self.name))?
            .map_err(|e| format!("{}: {e}", self.name))?;
        let words: Vec<u32> = {
            let view = slice
                .get_mapped_range()
                .map_err(|e| format!("{}: {e}", self.name))?;
            view.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect()
        };
        self.readback.unmap();
        Ok(words)
    }

    /// The GPU's digests of `header` for nonces `start .. start + count` (at most
    /// [`MAX_DIGESTS`]): for checking the kernel against the CPU.
    pub fn digests(
        &mut self,
        header: &[u8; HEADER_LEN],
        start: u64,
        count: u32,
    ) -> Result<Vec<[u8; 32]>, String> {
        let count = count.min(MAX_DIGESTS);
        let p = params(header, start, count, &[0; 32]);
        let words = self.run(
            &self.digest,
            &p,
            count,
            &self.digests,
            32 * u64::from(count),
        )?;
        Ok(words.as_chunks::<8>().0.iter().map(digest_bytes).collect())
    }
}

impl Search for Gpu {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn batch(&self) -> u64 {
        self.batch
    }

    fn search(
        &mut self,
        header: &[u8; HEADER_LEN],
        start: u64,
        count: u64,
        target: &[u8; 32],
        limit: usize,
    ) -> Result<Outcome, String> {
        // Never past u64::MAX (the CPU backend's rule too).
        let count = count.min(self.batch).min(u64::MAX - start);
        if count == 0 {
            return Ok(Outcome::default());
        }
        let mut mismatches = 0u64;
        let out = {
            let this = &*self;
            let mut dispatch = |s: u64, n: u64| this.dispatch(header, s, n, target);
            let mut confirm = |nonce: u64| {
                let hit = verify(header, nonce, target);
                if hit.is_none() {
                    mismatches += 1;
                    tracing::warn!(gpu = %this.name, nonce, "GPU hit not confirmed by the CPU");
                }
                hit
            };
            search_all(&mut dispatch, &mut confirm, start, count, limit)?
        };
        self.mismatches += mismatches;
        Ok(out)
    }
}

/// Hash for `seconds` on `gpu` with an unreachable target; hashes per second.
pub fn bench(gpu: &mut Gpu, seconds: u64) -> Result<u64, String> {
    let header = [0x5Au8; HEADER_LEN];
    let mut tried = 0u64;
    let mut nonce = 0u64;
    // One warm-up dispatch (pipeline compilation, clocks) outside the measurement.
    gpu.search(&header, nonce, gpu.batch, &[0; 32], 1)?;
    let start_measure = Instant::now();
    while start_measure.elapsed() < Duration::from_secs(seconds.max(1)) {
        let out = gpu.search(&header, nonce, gpu.batch, &[0; 32], 1)?;
        tried += out.tried;
        nonce = nonce.wrapping_add(out.tried);
    }
    let ms = u64::try_from(start_measure.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    Ok(tried.saturating_mul(1000) / ms)
}

/// xorshift64*: deterministic test headers from a seed.
fn next(x: &mut u64) -> u64 {
    *x ^= *x >> 12;
    *x ^= *x << 25;
    *x ^= *x >> 27;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// Compare the GPU with the CPU on `headers` headers made from `seed`, `per_header` nonces
/// each (some ranges cross a 2^32 boundary), and check that a search finds a planted hit.
/// Returns the number of digests compared; any difference is an error.
pub fn verify_against_cpu(
    gpu: &mut Gpu,
    headers: u32,
    per_header: u32,
    seed: u64,
) -> Result<u64, String> {
    let mut x = seed | 1;
    let mut compared = 0u64;
    for k in 0..headers {
        let mut header = [0u8; HEADER_LEN];
        for chunk in header.as_chunks_mut::<8>().0 {
            *chunk = next(&mut x).to_le_bytes();
        }
        let start = if k % 4 == 0 {
            // Cross the low word's wrap.
            (next(&mut x) & 0xFFFF_FFFF_0000_0000) | 0xFFFF_FF00
        } else {
            next(&mut x)
        };
        let start = start.min(u64::MAX - u64::from(per_header));
        let got = gpu.digests(&header, start, per_header)?;
        let mut cpu = HeaderHasher::new(&header);
        for (i, d) in (0u64..).zip(&got) {
            let want = cpu.hash(start + i);
            if *d != want {
                return Err(format!(
                    "{}: header {k} nonce {}: GPU {} CPU {}",
                    gpu.name,
                    start + i,
                    hex::encode(d),
                    hex::encode(want)
                ));
            }
            compared += 1;
        }
        // A search with the target set to one nonce's hash must find that nonce (or a lower
        // hash), and never report one the CPU rejects.
        if let Some(mid) = got.get(got.len() / 2) {
            let out = gpu.search(&header, start, u64::from(per_header), mid, MAX_HITS)?;
            let planted = start + u64::try_from(got.len() / 2).unwrap_or(0);
            if !out.hits.iter().any(|h| h.nonce == planted) && out.hits.len() < MAX_HITS {
                return Err(format!(
                    "{}: header {k}: the planted hit was not found",
                    gpu.name
                ));
            }
        }
    }
    if gpu.mismatches > 0 {
        return Err(format!("{}: {} unconfirmed hits", gpu.name, gpu.mismatches));
    }
    Ok(compared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_model_matches_the_cpu_hasher() {
        let mut x = 0x1234_5678_9abc_def1u64;
        for k in 0..200 {
            let mut header = [0u8; HEADER_LEN];
            for chunk in header.as_chunks_mut::<8>().0 {
                *chunk = next(&mut x).to_le_bytes();
            }
            // Every fourth range crosses the low word's wrap.
            let start = if k % 4 == 0 {
                0xFFFF_FFFE | (next(&mut x) << 32)
            } else {
                next(&mut x)
            };
            let start = start.min(u64::MAX - 8);
            let p = params(&header, start, 8, &[0xFF; 32]);
            let mut cpu = HeaderHasher::new(&header);
            for idx in 0..8u32 {
                let (nonce, words) = kernel_model(&p, idx);
                assert_eq!(nonce, start + u64::from(idx), "carry");
                assert_eq!(
                    digest_bytes(&words),
                    cpu.hash(nonce),
                    "header {k} idx {idx}"
                );
            }
        }
    }

    /// Run the text `compress_wgsl` generates (not the CPU model) on `state` and `block`: a
    /// small evaluator for its straight-line statements, with the FIPS 180-4 functions in Rust.
    fn eval_compress(src: &str, state: &mut [u32; 8], block: &[u32; 16]) {
        fn index(t: &str, prefix: &str) -> Option<usize> {
            t.strip_prefix(prefix)?.strip_suffix(']')?.parse().ok()
        }
        let call = |f: &str, a: &[u32]| match (f, a) {
            ("ssig0", &[x]) => x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3),
            ("ssig1", &[x]) => x.rotate_right(17) ^ x.rotate_right(19) ^ (x >> 10),
            ("bsig0", &[x]) => x.rotate_right(2) ^ x.rotate_right(13) ^ x.rotate_right(22),
            ("bsig1", &[x]) => x.rotate_right(6) ^ x.rotate_right(11) ^ x.rotate_right(25),
            ("ch", &[e, f, g]) => (e & f) ^ (!e & g),
            ("maj", &[a, b, c]) => (a & b) ^ (a & c) ^ (b & c),
            _ => panic!("unknown call {f}"),
        };
        let (_, body) = src.split_once("{\n").unwrap();
        let body = body.trim_end().strip_suffix('}').unwrap();
        let mut env: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        for stmt in body.replace(['{', '}'], " ").split(';') {
            let stmt = stmt.trim();
            if stmt.is_empty() {
                continue;
            }
            let (lhs, rhs) = stmt.split_once(" = ").unwrap();
            let term = |t: &str| -> u32 {
                let t = t.trim();
                if let Some(i) = index(t, "(*block)[") {
                    block[i]
                } else if let Some(i) = index(t, "(*state)[") {
                    state[i]
                } else if let Some(hex) = t.strip_prefix("0x") {
                    u32::from_str_radix(hex.trim_end_matches('u'), 16).unwrap()
                } else if let Some((f, args)) = t.split_once('(') {
                    let args: Vec<u32> = args
                        .trim_end_matches(')')
                        .split(',')
                        .map(|a| env[a.trim()])
                        .collect();
                    call(f, &args)
                } else {
                    env[t]
                }
            };
            let v = rhs.split(" + ").map(term).fold(0u32, u32::wrapping_add);
            let lhs = lhs
                .trim_start_matches("let ")
                .trim_start_matches("var ")
                .trim();
            if let Some(i) = index(lhs, "(*state)[") {
                state[i] = v;
            } else {
                env.insert(lhs.to_owned(), v);
            }
        }
    }

    #[test]
    fn the_generated_compression_function_is_sha256() {
        let src = compress_wgsl();
        let mut x = 0x0bad_5eed_1234_5678u64;
        for _ in 0..50 {
            let mut st = [0u32; 8];
            let mut blk = [0u32; 16];
            for w in st.iter_mut().chain(blk.iter_mut()) {
                *w = u32::try_from(next(&mut x) >> 32).unwrap();
            }
            let mut want = st;
            compress256(&mut want, &[words_to_block(&blk)]);
            let mut got = st;
            eval_compress(&src, &mut got, &blk);
            assert_eq!(got, want);
        }
        // The check has teeth: two schedule words swapped give another digest.
        let swapped = src.replacen("+ w9 + ssig0(w1) +", "+ w1 + ssig0(w9) +", 1);
        assert_ne!(swapped, src);
        let (mut a, mut b) = ([1u32; 8], [1u32; 8]);
        let blk: [u32; 16] = std::array::from_fn(|i| u32::try_from(i).unwrap() * 0x0101_0101);
        eval_compress(&src, &mut a, &blk);
        eval_compress(&swapped, &mut b, &blk);
        assert_ne!(a, b);
    }

    #[test]
    fn an_overflowing_dispatch_loses_no_hit() {
        // Every seventh nonce is a hit; the fake kernel has `SLOTS` slots and stores the last
        // hits it found (in reverse), as atomic order on a GPU would: arbitrary ones.
        let is_hit = |n: u64| n % 7 == 3;
        let hit = |n: u64| Hit {
            nonce: n,
            hash: [0; 32],
        };
        let dispatches = std::cell::Cell::new(0u32);
        let mut dispatch = |s: u64, n: u64| -> Result<(u64, Vec<u64>), String> {
            dispatches.set(dispatches.get() + 1);
            let all: Vec<u64> = (s..s + n).filter(|&k| is_hit(k)).collect();
            let stored = all.iter().rev().take(MAX_HITS).copied().collect();
            Ok((u64::try_from(all.len()).unwrap(), stored))
        };
        let start = 7 * 142_857u64; // a multiple of 7: hits at start + 3, start + 10, …
        let n = 7 * 5000;
        let mut confirm = |k: u64| is_hit(k).then(|| hit(k));
        let out = search_all(&mut dispatch, &mut confirm, start, n, MAX_HITS).unwrap();
        let first: Vec<u64> = (start..).filter(|&k| is_hit(k)).take(MAX_HITS).collect();
        assert_eq!(out.hits.iter().map(|h| h.nonce).collect::<Vec<_>>(), first);
        // `tried` ends at the last hit returned: the next call starts right after it.
        assert_eq!(out.tried, first[MAX_HITS - 1] - start + 1);

        // A range within the slots: every hit and every nonce tried, in one dispatch.
        dispatches.set(0);
        let out = search_all(&mut dispatch, &mut confirm, start, 700, MAX_HITS).unwrap();
        assert_eq!((out.hits.len(), out.tried, dispatches.get()), (100, 700, 1));

        // The CPU refuses a nonce the kernel stored: it is dropped, the rest kept.
        let mut picky = |k: u64| (is_hit(k) && k != start + 3).then(|| hit(k));
        let out = search_all(&mut dispatch, &mut picky, start, 700, 1).unwrap();
        assert_eq!(out.hits.first().map(|h| h.nonce), Some(start + 10));
        assert_eq!(out.tried, 11);
    }

    #[test]
    fn the_parameters_hold_the_target_and_range_big_endian() {
        let mut target = [0u8; 32];
        target[0] = 0x01;
        target[31] = 0xFE;
        let p = params(&[0; HEADER_LEN], 0x0000_0001_FFFF_FFF0, 77, &target);
        assert_eq!(p[layout::TARGET], 0x0100_0000);
        assert_eq!(p[layout::TARGET + 7], 0xFE);
        assert_eq!((p[layout::START_LO], p[layout::START_HI]), (0xFFFF_FFF0, 1));
        assert_eq!((p[layout::COUNT], p[layout::MAX_HITS]), (77, 1024));
    }

    #[test]
    fn the_kernel_is_valid_wgsl() {
        let src = shader();
        assert!(!src.contains("@COMPRESS@"));
        let module = wgpu::naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{e}"));
        let mut v = wgpu::naga::valid::Validator::new(
            wgpu::naga::valid::ValidationFlags::all(),
            wgpu::naga::valid::Capabilities::empty(),
        );
        v.validate(&module).unwrap_or_else(|e| panic!("{e:?}"));
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["search", "digest"]);
    }
}
