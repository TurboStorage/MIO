// Pure layout math for the live 3D stages (Live3DStage.ts): which projected labels can be shown without touching
// another label, and where the camera sits to frame a box of data. No three.js or DOM here, so node tests run it.

export interface LabelRect {
  /** Top-left corner in CSS pixels, after the label's alignment is applied. */
  x: number;
  y: number;
  w: number;
  h: number;
  /** Higher priority is placed first (titles and the current-second label outrank tick labels). */
  priority: number;
  /** Insertion order: the earlier label wins among equal priorities. */
  order: number;
}

/**
 * Screen-space collision pass. Labels are placed in priority order; a label whose box (plus `pad` px on every side)
 * overlaps an already placed label is hidden. Returns one flag per input, in the input's order: true = shown.
 */
export function layoutLabels(items: readonly LabelRect[], pad = 3): boolean[] {
  const shown = items.map(() => false);
  const idx = items.map((_, i) => i).sort((a, b) => items[b].priority - items[a].priority || items[a].order - items[b].order);
  const placed: LabelRect[] = [];
  for (const i of idx) {
    const c = items[i];
    const hit = placed.some(
      (p) => c.x < p.x + p.w + pad && p.x < c.x + c.w + pad && c.y < p.y + p.h + pad && p.y < c.y + c.h + pad,
    );
    if (hit) continue;
    placed.push(c);
    shown[i] = true;
  }
  return shown;
}

/**
 * Moves a label box so it sits fully inside a stage of `width` x `height`, `margin` px from each edge. Only the position
 * changes, never the size; a box wider than the stage is pinned to the left or top margin.
 */
export function clampLabelRect(r: LabelRect, width: number, height: number, margin = 4): LabelRect {
  const x = Math.min(Math.max(r.x, margin), Math.max(margin, width - margin - r.w));
  const y = Math.min(Math.max(r.y, margin), Math.max(margin, height - margin - r.h));
  return { ...r, x, y };
}

export interface FitView {
  /** Point the orbit controls look at (centre of the data box). */
  target: [number, number, number];
  /** Distance from the target that frames a sphere of `radius` at this field of view. */
  distance: number;
  /** Radius of the sphere that encloses the box (never below `minRadius`). */
  radius: number;
}

/**
 * Camera framing for a data box given its min and max corners. The box is enclosed by a sphere (so the view does not
 * change when the camera turns), and the distance puts that sphere inside the vertical field of view with a margin.
 */
export function fitView(min: readonly [number, number, number], max: readonly [number, number, number], fovDeg: number, margin = 1.15, minRadius = 0.5): FitView {
  const target: [number, number, number] = [(min[0] + max[0]) / 2, (min[1] + max[1]) / 2, (min[2] + max[2]) / 2];
  const dx = max[0] - min[0];
  const dy = max[1] - min[1];
  const dz = max[2] - min[2];
  const radius = Math.max(minRadius, Math.sqrt(dx * dx + dy * dy + dz * dz) / 2);
  const distance = (radius / Math.sin((fovDeg * Math.PI) / 360)) * margin;
  return { target, distance, radius };
}

export interface DiskColumn {
  /** Height of each box in CSS pixels. */
  h: number;
  /** Offset of the first box from the top of the column. */
  top: number;
  /** Height of the whole stack, boxes and gaps. */
  total: number;
}

/**
 * Stack of `count` boxes in a column of `availH`, separated by `gap`. Each box takes an equal share of the height up to
 * `maxH`; a full column is shared out (boxes shrink, never overflow). The stack is centred, so its top and bottom
 * insets are equal.
 */
export function diskColumnLayout(availH: number, count: number, gap: number, maxH: number): DiskColumn {
  if (count <= 0) return { h: 0, top: Math.max(0, availH) / 2, total: 0 };
  const share = (availH - gap * (count - 1)) / count;
  const h = Math.max(0, Math.min(maxH, share));
  const total = count * h + gap * (count - 1);
  return { h, top: (availH - total) / 2, total };
}
