/* The ltr-pool dashboard: reads /stats every 10 s and writes it into the page as text only. */
"use strict";

const COIN = 100000000n;

function el(id) {
  return document.getElementById(id);
}

function text(node, value) {
  node.textContent = value;
}

function group(digits) {
  return String(digits).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/* A decimal string of hashes per second, with an SI prefix above 1,000. */
function rate(decimal) {
  const n = BigInt(decimal);
  const units = ["H/s", "kH/s", "MH/s", "GH/s", "TH/s", "PH/s", "EH/s"];
  let i = 0;
  let scaled = n * 100n;
  while (scaled >= 100000n && i < units.length - 1) {
    scaled /= 1000n;
    i += 1;
  }
  const whole = scaled / 100n;
  const frac = String(scaled % 100n).padStart(2, "0");
  return i === 0 ? `${group(n)} H/s` : `${whole}.${frac} ${units[i]}`;
}

function ltr(units) {
  const n = BigInt(units);
  return `${group(n / COIN)}.${String(n % COIN).padStart(8, "0")}`;
}

function utc(seconds) {
  return `${new Date(seconds * 1000).toISOString().slice(0, 19).replace("T", " ")}`;
}

function row(cells) {
  const tr = document.createElement("tr");
  cells.forEach((c, i) => {
    const cell = document.createElement(i === 0 ? "th" : "td");
    if (i === 0) cell.scope = "row";
    text(cell, c);
    tr.append(cell);
  });
  return tr;
}

function fact(label, value) {
  const div = document.createElement("div");
  const dt = document.createElement("dt");
  const dd = document.createElement("dd");
  text(dt, label);
  text(dd, value);
  div.append(dt, dd);
  return div;
}

function render(s) {
  text(el("network"), s.network);
  text(el("hashrate"), s.hashrate ? rate(s.hashrate.hashes_per_second) : "–");
  text(el("workers"), group(s.workers.connected));
  text(el("found"), `${group(s.blocks.accepted)} accepted, ${group(s.blocks.rejected)} not`);
  text(el("height"), s.job ? group(s.job.height) : "no template yet");

  el("windows").replaceChildren(
    ...s.windows.map((w) =>
      row([`last ${w.minutes} min`, group(w.shares), rate(w.hashes_per_second)]),
    ),
  );
  text(
    el("totals"),
    `Since start (${group(s.uptime_secs)} s ago): ${group(s.shares.accepted)} shares accepted, ${group(s.shares.rejected)} refused. Fee ${s.fee_bps / 100}%.`,
  );

  const job = el("job");
  if (s.job) {
    job.replaceChildren(
      fact("Height", group(s.job.height)),
      fact("Parent", s.job.prev_hash),
      fact("Bits", s.job.bits),
      fact("Expected hashes per block", group(s.job.block_work)),
      fact("Transactions", group(s.job.transactions)),
      fact("Coinbase value (LTR)", ltr(s.job.coinbase_value)),
    );
  } else {
    job.replaceChildren(fact("Template", "none yet: is the node reachable?"));
  }

  const blocks = s.blocks.recent.map((b) => row([group(b.height), b.hash, utc(b.time), ltr(b.reward)]));
  el("blocks").replaceChildren(...(blocks.length ? blocks : [row(["none yet", "", "", ""])]));

  const names = el("names");
  if (s.workers.names_shown) {
    text(el("names-note"), "Worker names as miners sent them (shown because the operator turned them on).");
    names.replaceChildren(
      ...s.workers.names.map((w) => {
        const li = document.createElement("li");
        text(li, `${w.name === "" ? "(no name)" : w.name}: ${group(w.connections)} connection${w.connections === 1 ? "" : "s"}`);
        return li;
      }),
    );
  } else {
    text(el("names-note"), "Worker names are not shown (start ltr-pool with --stats-worker-names to show them). No miner's address is ever shown.");
    names.replaceChildren();
  }
  text(el("status"), `Updated ${utc(s.time)} UTC.`);
}

async function refresh() {
  try {
    const r = await fetch("/stats", { headers: { accept: "application/json" }, cache: "no-store" });
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    render(await r.json());
  } catch (e) {
    text(el("status"), `Could not read /stats: ${e.message}. Retrying.`);
  }
}

refresh();
setInterval(refresh, 10000);
