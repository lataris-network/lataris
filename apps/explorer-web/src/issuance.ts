// The subsidy schedule era by era ([SUBSIDY-1], ADR 0013), for the supply page's drawing and its table. It is
// worked out from the four numbers /api/supply gives (first subsidy, halving interval, launch period, and the
// most that can ever be issued) and is drawn only when its total equals the API's `most_ever`, so the page
// never shows a schedule the node does not agree with.

export interface Era {
  /** 0 for the first. */
  index: number;
  /** First and last height of the era. */
  from: number;
  to: number;
  /** Subsidy a block in this era pays (units). */
  subsidy: number;
  /** Blocks of the era that pay it (the genesis block and the launch period pay nothing). */
  paying: number;
  /** All the schedule has issued by the era's last block (units). */
  issuedAtEnd: number;
}

export interface Schedule {
  initial_subsidy: number;
  halving_interval: number;
  launch_free_blocks: number;
  most_ever: number;
}

/** The eras up to the last that pays a subsidy; null when they do not add up to `most_ever`. */
export function issuanceEras(s: Schedule): Era[] | null {
  const h = s.halving_interval;
  if (!(h > 0) || !Number.isSafeInteger(s.initial_subsidy) || s.initial_subsidy <= 0) return null;
  const eras: Era[] = [];
  let issued = 0;
  for (let k = 0; k < 64; k += 1) {
    const subsidy = Math.floor(s.initial_subsidy / 2 ** k);
    if (subsidy === 0) break;
    const from = k * h;
    const to = (k + 1) * h - 1;
    const firstPaying = Math.max(from, s.launch_free_blocks + 1, 1);
    const paying = Math.max(0, to - firstPaying + 1);
    issued += paying * subsidy;
    eras.push({ index: k, from, to, subsidy, paying, issuedAtEnd: issued });
  }
  return issued === s.most_ever ? eras : null;
}

/** What the schedule has issued by `height` (blocks 1 to `height`), from the eras. */
export function issuedBy(eras: Era[], launchFree: number, height: number): number {
  let issued = 0;
  for (const e of eras) {
    if (height < e.from) break;
    const first = Math.max(e.from, launchFree + 1, 1);
    const last = Math.min(e.to, height);
    if (last >= first) issued += (last - first + 1) * e.subsidy;
  }
  return issued;
}
