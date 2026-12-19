// Hardware icons for the Live overview cards: shaded vector illustrations drawn to real proportions,
// 10 SVG units per millimetre. Each is turned into an <img> once and drawn onto the canvas with drawImage.
//
// m2:   M.2 2280 M-key, top side, connector on the right. Top-side pads are the odd pins at 0.5 mm pitch:
//       pins 75..67 (5 pads), the key (59..65 absent), pins 57..1 (29 pads). Half-moon for the standoff screw.
// hdd:  3.5" drive top cover (147 x 101.6 mm), platter dome, spindle and actuator screws, label.
// ssd25: 2.5" SATA SSD shell (100 x 69.85 mm) with label.
// gpu:  graphics card fan side (304 mm) as in product photos: shroud, heatsink fins, board edge and the PCIe x16 tab
//       (11 pads, key, 71 pads at 1.0 mm, retention hook). Fan blades are a separate image so the canvas can spin them.
// dimm: DDR5 UDIMM (133.35 x 31.25 mm), 0.85 mm contacts, key just off centre, 4 + 4 DRAM around the PMIC cluster.
// cpu:  desktop CPU package top view, substrate and nickel heat spreader.

export type HwIconKind = "m2" | "hdd" | "ssd25" | "gpu" | "gpuFan" | "dimm" | "cpu";

export const HW_ICON_SIZE: Record<HwIconKind, { w: number; h: number }> = {
  m2: { w: 800, h: 220 },
  hdd: { w: 1470, h: 1016 },
  ssd25: { w: 1000, h: 698 },
  gpu: { w: 3040, h: 1440 },
  gpuFan: { w: 1000, h: 1000 },
  dimm: { w: 1334, h: 313 },
  cpu: { w: 410, h: 410 },
};

/** Fan centres and radius in gpu icon units, for spinning the blade image over the body. */
export const GPU_FANS = { cy: 640, r: 430, cx: [540, 1520, 2500] };

const GOLD = `<linearGradient id="gold" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#a87a22"/><stop offset=".45" stop-color="#f6d98a"/><stop offset="1" stop-color="#c3922f"/></linearGradient>`;
const GOLD_V = `<linearGradient id="goldv" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#c3922f"/><stop offset=".5" stop-color="#f6d98a"/><stop offset="1" stop-color="#a87a22"/></linearGradient>`;
const IC = `<linearGradient id="ic" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3a3d44"/><stop offset=".55" stop-color="#202227"/><stop offset="1" stop-color="#16171a"/></linearGradient>`;

function chip(x: number, y: number, w: number, h: number, lines: number[]): string {
  const etch = lines
    .map((lw, i) => `<rect x="${x + 12}" y="${y + 16 + i * 14}" width="${lw}" height="6" rx="2" fill="#ffffff" opacity=".22"/>`)
    .join("");
  return (
    `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="5" fill="url(#ic)" stroke="#0a0b0d" stroke-width="2"/>` +
    `<rect x="${x + 2}" y="${y + 2}" width="${w - 4}" height="${h - 4}" rx="4" fill="none" stroke="#ffffff" stroke-opacity=".07" stroke-width="2"/>` +
    `<circle cx="${x + 10}" cy="${y + h - 10}" r="3.5" fill="#000" opacity=".55"/>` +
    etch
  );
}

function smd(x: number, y: number, vertical = false): string {
  const w = vertical ? 6 : 12;
  const h = vertical ? 12 : 6;
  const end = vertical
    ? `<rect x="${x}" y="${y}" width="${w}" height="3" fill="#cfd3d8"/><rect x="${x}" y="${y + h - 3}" width="${w}" height="3" fill="#cfd3d8"/>`
    : `<rect x="${x}" y="${y}" width="3" height="${h}" fill="#cfd3d8"/><rect x="${x + w - 3}" y="${y}" width="3" height="${h}" fill="#cfd3d8"/>`;
  return `<rect x="${x}" y="${y}" width="${w}" height="${h}" fill="#a07c50"/>${end}`;
}

function m2Svg(): string {
  // Outline: key notch on the right edge centred on pad 6.5 (y = 17.5 + 6.5 * 5 = 50), 1.2 mm wide, 3.6 mm deep.
  const outline =
    "M8 0 H792 Q800 0 800 8 V44 H770 A6 6 0 0 0 770 56 H800 V212 Q800 220 792 220 H8 Q0 220 0 212 V127.5 A17.5 17.5 0 0 0 0 92.5 V8 Q0 0 8 0 Z";
  let pads = "";
  for (let i = 0; i < 38; i++) {
    if (i >= 5 && i <= 8) continue;
    const y = 17.5 + i * 5 - 1.75;
    const x = i === 0 || i === 37 ? 776 : 771;
    pads += `<rect x="${x}" y="${y.toFixed(2)}" width="${800 - x}" height="3.5" fill="url(#gold)"/>`;
  }
  let caps = "";
  for (let k = 0; k < 7; k++) caps += smd(300 + k * 22, 190);
  for (let k = 0; k < 5; k++) caps += smd(120 + k * 22, 190);
  for (let k = 0; k < 4; k++) caps += smd(560 + k * 20, 22);
  for (let k = 0; k < 3; k++) caps += smd(715, 70 + k * 20, true);
  caps += smd(460, 185) + smd(480, 185) + smd(735, 140) + smd(735, 125);
  const testPads = [40, 58, 76].map((y) => `<circle cx="46" cy="${y}" r="4" fill="url(#gold)"/>`).join("");
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 220"><defs>` +
    `<linearGradient id="pcb" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#22262d"/><stop offset="1" stop-color="#121418"/></linearGradient>` +
    GOLD +
    IC +
    `</defs>` +
    `<path d="${outline}" fill="url(#pcb)" stroke="#07080a" stroke-width="2"/>` +
    `<path d="${outline}" fill="none" stroke="#ffffff" stroke-opacity=".10" stroke-width="2" transform="translate(1 1) scale(.9975 .99)"/>` +
    // silkscreen outlines and the 2280 length marks
    `<g fill="none" stroke="#e8ecf2" stroke-opacity=".38" stroke-width="1.6"><rect x="562" y="37" width="156" height="146" rx="4"/><rect x="462" y="42" width="96" height="136" rx="3"/><path d="M20 20 h18 M20 20 v18 M20 200 h18 M20 200 v-18"/></g>` +
    chip(110, 42, 160, 135, [92, 70, 54]) +
    chip(290, 42, 160, 135, [92, 70, 54]) +
    chip(470, 50, 80, 120, [52, 40]) +
    chip(570, 45, 140, 130, [96, 76, 60]) +
    chip(728, 150, 32, 30, []) +
    caps +
    testPads +
    pads +
    `</svg>`
  );
}

function hddSvg(): string {
  const screws = [
    [44, 44], [44, 972], [1426, 44], [1426, 972], [735, 34], [735, 982], [1150, 34], [1150, 982],
  ]
    .map(([x, y]) => `<circle cx="${x}" cy="${y}" r="15" fill="#9aa0a8" stroke="#5c6168" stroke-width="3"/><path d="M${x - 7} ${y} h14 M${x} ${y - 7} v14" stroke="#3d4147" stroke-width="3"/>`)
    .join("");
  let barcode = "";
  let bx = 90;
  for (let i = 0; i < 46; i++) {
    const w = [3, 5, 2, 7, 3, 2, 4][i % 7];
    barcode += `<rect x="${bx}" y="790" width="${w}" height="90" fill="#1b1c1f"/>`;
    bx += w + [3, 2, 4, 3, 5, 2][i % 6];
  }
  const text = [
    [90, 120, 300, 26], [90, 170, 420, 16], [90, 200, 380, 16], [90, 230, 400, 16], [90, 300, 260, 16], [90, 330, 330, 16],
    [90, 360, 300, 16], [90, 430, 420, 16], [90, 460, 360, 16], [90, 520, 200, 16], [90, 550, 280, 16], [90, 700, 340, 18],
  ]
    .map(([x, y, w, h]) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="3" fill="#2a2c30" opacity=".75"/>`)
    .join("");
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1470 1016"><defs>` +
    `<linearGradient id="lid" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#eef0f3"/><stop offset=".5" stop-color="#cfd3d9"/><stop offset="1" stop-color="#aab0b8"/></linearGradient>` +
    `<radialGradient id="dome" cx=".45" cy=".4" r=".6"><stop offset="0" stop-color="#ffffff" stop-opacity=".35"/><stop offset="1" stop-color="#000000" stop-opacity=".06"/></radialGradient>` +
    `<linearGradient id="hub" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#e9ecef"/><stop offset="1" stop-color="#8f959d"/></linearGradient>` +
    `</defs>` +
    `<rect x="0" y="0" width="1470" height="1016" rx="22" fill="#7f858d"/>` +
    `<rect x="12" y="12" width="1446" height="992" rx="16" fill="url(#lid)" stroke="#6a7078" stroke-width="3"/>` +
    // pressed dome over the platter stack and the actuator bay
    `<circle cx="950" cy="508" r="468" fill="url(#dome)" stroke="#000" stroke-opacity=".14" stroke-width="6"/>` +
    `<circle cx="950" cy="508" r="460" fill="none" stroke="#fff" stroke-opacity=".45" stroke-width="3"/>` +
    `<circle cx="345" cy="800" r="120" fill="url(#dome)" stroke="#000" stroke-opacity=".12" stroke-width="5"/>` +
    // spindle clamp screw and actuator pivot screw
    `<circle cx="950" cy="508" r="78" fill="url(#hub)" stroke="#5c6168" stroke-width="4"/>` +
    `<circle cx="950" cy="508" r="26" fill="#6d737b"/><path d="M936 508h28M950 494v28" stroke="#3a3e44" stroke-width="5"/>` +
    `<circle cx="345" cy="800" r="44" fill="url(#hub)" stroke="#5c6168" stroke-width="4"/><circle cx="345" cy="800" r="14" fill="#5f656d"/>` +
    // label
    `<rect x="60" y="70" width="600" height="840" rx="10" fill="#f6f6f3" stroke="#c9ccd0" stroke-width="3"/>` +
    `<rect x="60" y="70" width="600" height="20" fill="#1e5b3a" opacity=".85"/>` +
    text +
    barcode +
    `<circle cx="1330" cy="890" r="16" fill="#e9e9e4" stroke="#8c9198" stroke-width="3"/><circle cx="1330" cy="890" r="5" fill="#555"/>` +
    screws +
    `</svg>`
  );
}

function ssd25Svg(): string {
  const text = [
    [190, 230, 300, 30], [190, 290, 420, 18], [190, 325, 360, 18], [190, 360, 390, 18], [190, 430, 250, 18],
  ]
    .map(([x, y, w, h]) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="4" fill="#2b2d31" opacity=".8"/>`)
    .join("");
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 698"><defs>` +
    `<linearGradient id="shell" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#4a4f57"/><stop offset=".6" stop-color="#2b2e34"/><stop offset="1" stop-color="#1d1f23"/></linearGradient>` +
    `</defs>` +
    `<rect x="0" y="0" width="1000" height="698" rx="30" fill="url(#shell)" stroke="#0d0e10" stroke-width="4"/>` +
    `<rect x="6" y="6" width="988" height="686" rx="26" fill="none" stroke="#fff" stroke-opacity=".12" stroke-width="3"/>` +
    `<rect x="140" y="150" width="720" height="400" rx="14" fill="#e9eaec" stroke="#b9bcc1" stroke-width="3"/>` +
    text +
    `<rect x="190" y="480" width="200" height="40" rx="4" fill="#2b2d31" opacity=".8"/>` +
    [[60, 60], [60, 638], [940, 60], [940, 638]]
      .map(([x, y]) => `<circle cx="${x}" cy="${y}" r="14" fill="#1a1b1e" stroke="#5a5f66" stroke-width="3"/>`)
      .join("") +
    `</svg>`
  );
}

function gpuSvg(): string {
  // Fan side as in product photos: shroud with faceted ridges, heatsink fins showing between shroud and board,
  // the board edge, and only the PCIe x16 tab below it: pads at 1.0 mm pitch, 11 pads, key, 71 pads, retention hook.
  const fStart = 470;
  let fingers = "";
  for (let i = 0; i < 82; i++) {
    const x = fStart + i * 10 + (i >= 11 ? 22 : 0);
    fingers += `<rect x="${x}" y="1352" width="7" height="${i === 0 || i === 81 ? 66 : 76}" fill="url(#goldv)"/>`;
  }
  let fins = "";
  for (let x = 70; x < 2990; x += 14) fins += `<rect x="${x}" y="1236" width="6" height="66" fill="#5b616a"/>`;
  const wells = GPU_FANS.cx
    .map(
      (cx) =>
        `<circle cx="${cx}" cy="${GPU_FANS.cy}" r="${GPU_FANS.r + 40}" fill="#0a0b0d"/>` +
        `<circle cx="${cx}" cy="${GPU_FANS.cy}" r="${GPU_FANS.r + 40}" fill="none" stroke="#3b4048" stroke-width="10"/>` +
        `<circle cx="${cx}" cy="${GPU_FANS.cy}" r="${GPU_FANS.r + 52}" fill="none" stroke="#000" stroke-opacity=".6" stroke-width="10"/>`,
    )
    .join("");
  // faceted ridges between and under the fans
  const ridges = [
    "M1010 1150 L1120 1150 L1260 1236 L1140 1236 Z",
    "M2000 1150 L2110 1150 L2250 1236 L2130 1236 Z",
    "M1030 140 L1110 140 L1080 560 L1020 520 Z",
    "M2020 140 L2100 140 L2070 560 L2010 520 Z",
    "M60 1150 L980 1150 L1000 1180 L60 1180 Z",
    "M1300 1150 L1960 1150 L1980 1180 L1300 1180 Z",
    "M2300 1150 L2980 1150 L2980 1180 L2320 1180 Z",
  ]
    .map((d) => `<path d="${d}" fill="#3a3f48" opacity=".75"/>`)
    .join("");
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 3040 1440"><defs>` +
    GOLD_V +
    `<linearGradient id="shroud" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#33373f"/><stop offset=".55" stop-color="#1e2126"/><stop offset="1" stop-color="#141519"/></linearGradient>` +
    `</defs>` +
    // board edge with the x16 tab and its retention hook
    `<rect x="40" y="1290" width="2960" height="34" fill="#121418"/>` +
    `<path d="M450 1320 H1330 V1372 H1372 V1430 H1300 V1420 H450 Z" fill="#121418"/>` +
    fingers +
    fins +
    // shroud
    `<rect x="0" y="40" width="3040" height="1200" rx="56" fill="url(#shroud)" stroke="#08090b" stroke-width="5"/>` +
    `<rect x="10" y="50" width="3020" height="1180" rx="50" fill="none" stroke="#fff" stroke-opacity=".09" stroke-width="5"/>` +
    ridges +
    wells +
    `</svg>`
  );
}

function gpuFanSvg(): string {
  // 7 broad, deeply swept blades as on current triple-fan cards; overlap gives the layered look. Tips at r = 430.
  const blade =
    "M0 -150 C 26 -299, 137 -376, 276.4 -329.4 A 430 430 0 0 1 428.4 -37.5 C 310 -113, 164 -115, 106 -106 A 150 150 0 0 0 0 -150 Z";
  const blades: string[] = [];
  for (let i = 0; i < 7; i++) {
    blades.push(`<path transform="rotate(${((i * 360) / 7).toFixed(2)})" d="${blade}" fill="url(#blade)" stroke="#000" stroke-opacity=".7" stroke-width="5"/>`);
  }
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-500 -500 1000 1000"><defs>` +
    `<linearGradient id="blade" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3d424a"/><stop offset=".5" stop-color="#202328"/><stop offset="1" stop-color="#121316"/></linearGradient>` +
    `<radialGradient id="hubg" cx=".4" cy=".35" r=".75"><stop offset="0" stop-color="#3a3e46"/><stop offset="1" stop-color="#15171a"/></radialGradient>` +
    `</defs>` +
    blades.join("") +
    `<circle r="152" fill="url(#hubg)" stroke="#060708" stroke-width="6"/>` +
    `<circle r="128" fill="none" stroke="#9aa1ab" stroke-opacity=".35" stroke-width="4"/>` +
    `</svg>`
  );
}

function dimmSvg(): string {
  // DDR5 UDIMM, 133.35 x 31.25 mm, contacts along the bottom at 0.85 mm pitch (144 on this side), key just off centre,
  // latch notches on both short sides, four DRAM packages each side of the PMIC and power-stage cluster.
  const W = 1334;
  const keyX = 692;
  const outline =
    `M10 0 H${W - 10} Q${W} 0 ${W} 10 V170 A16 16 0 0 0 ${W} 202 V303 L${W - 10} 313 ` +
    `H${keyX + 9} V286 A9 9 0 0 0 ${keyX - 9} 286 V313 H10 L0 303 V202 A16 16 0 0 0 0 170 V10 Q0 0 10 0 Z`;
  let pads = "";
  let x = 52;
  for (let i = 0; i < 144; i++) {
    if (Math.abs(x + 3 - keyX) < 14) x += 22;
    pads += `<rect x="${x.toFixed(1)}" y="276" width="5.6" height="33" fill="url(#goldv)"/>`;
    x += 8.5;
  }
  const dram = [90, 220, 350, 480, 790, 920, 1050, 1180]
    .map((cx) => `<rect x="${cx}" y="62" width="104" height="128" rx="4" fill="url(#ic)" stroke="#060708" stroke-width="2"/>` +
      `<rect x="${cx + 14}" y="84" width="60" height="6" rx="2" fill="#fff" opacity=".22"/><rect x="${cx + 14}" y="98" width="44" height="6" rx="2" fill="#fff" opacity=".22"/>` +
      `<circle cx="${cx + 10}" cy="${180}" r="3" fill="#000" opacity=".6"/>`)
    .join("");
  const pmic =
    `<rect x="636" y="120" width="62" height="62" rx="4" fill="url(#ic)" stroke="#060708" stroke-width="2"/>` +
    [[612, 92], [706, 92], [612, 192], [706, 192]].map(([px, py]) => `<rect x="${px}" y="${py}" width="24" height="22" rx="3" fill="#8f949b" stroke="#55595f" stroke-width="2"/>`).join("") +
    `<rect x="650" y="52" width="34" height="26" rx="3" fill="url(#ic)" stroke="#060708" stroke-width="2"/>`;
  let caps = "";
  for (let k = 0; k < 8; k++) caps += smd(96 + k * 32, 214);
  for (let k = 0; k < 8; k++) caps += smd(800 + k * 32, 214);
  for (let k = 0; k < 4; k++) caps += smd(600 + k * 30, 232);
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1334 313"><defs>` +
    GOLD_V +
    IC +
    `<linearGradient id="pcbd" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#202329"/><stop offset="1" stop-color="#121417"/></linearGradient>` +
    `</defs>` +
    `<path d="${outline}" fill="url(#pcbd)" stroke="#050607" stroke-width="2"/>` +
    `<path d="M30 250 H${W - 30}" stroke="#e8ecf2" stroke-opacity=".18" stroke-width="2"/>` +
    dram +
    pmic +
    caps +
    pads +
    `</svg>`
  );
}

function cpuSvg(): string {
  // Desktop CPU package, top view: substrate with edge capacitors, nickel-plated heat spreader with laser marking.
  let caps = "";
  for (let k = 0; k < 10; k++) caps += smd(34 + k * 34, 14) + smd(34 + k * 34, 380);
  for (let k = 0; k < 9; k++) caps += smd(12, 48 + k * 36, true) + smd(390, 48 + k * 36, true);
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 410 410"><defs>` +
    `<linearGradient id="sub" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3f6b46"/><stop offset="1" stop-color="#244330"/></linearGradient>` +
    `<linearGradient id="ihs" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#f1f3f5"/><stop offset=".45" stop-color="#c7ccd2"/><stop offset="1" stop-color="#9aa1a9"/></linearGradient>` +
    `</defs>` +
    `<rect x="0" y="0" width="410" height="410" rx="12" fill="url(#sub)" stroke="#16261b" stroke-width="3"/>` +
    caps +
    `<path d="M10 400 L10 370 L40 400 Z" fill="#d4af37"/>` +
    `<rect x="48" y="48" width="314" height="314" rx="22" fill="url(#ihs)" stroke="#7d848c" stroke-width="4"/>` +
    `<rect x="56" y="56" width="298" height="298" rx="18" fill="none" stroke="#fff" stroke-opacity=".5" stroke-width="3"/>` +
    [[90, 170, 200], [90, 200, 150], [90, 230, 180], [90, 270, 120]]
      .map(([lx, ly, lw]) => `<rect x="${lx}" y="${ly}" width="${lw}" height="12" rx="3" fill="#5f666e" opacity=".5"/>`)
      .join("") +
    `</svg>`
  );
}

const BUILD: Record<HwIconKind, () => string> = { m2: m2Svg, hdd: hddSvg, ssd25: ssd25Svg, gpu: gpuSvg, gpuFan: gpuFanSvg, dimm: dimmSvg, cpu: cpuSvg };
const cache = new Map<HwIconKind, HTMLImageElement>();

/** The icon image once it has loaded, else null (the caller draws nothing this frame and tries again next frame). */
export function hwIcon(kind: HwIconKind): HTMLImageElement | null {
  let img = cache.get(kind);
  if (!img) {
    img = new Image();
    img.decoding = "async";
    img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(BUILD[kind]())}`;
    cache.set(kind, img);
  }
  return img.complete && img.naturalWidth > 0 ? img : null;
}

/** For tests: the raw SVG text of an icon. */
export function hwIconSvg(kind: HwIconKind): string {
  return BUILD[kind]();
}

/** 3.5" hard drive by model family (Seagate ST...DM/NM/VN..., WD ...EZ/FZ/PZ, Toshiba, HGST). */
export function isHddModel(model: string): boolean {
  return /^(ST\d+(DM|NM|NE|VN|VX|LM)|WDC?\s?WD\d+[A-Z]{2}[A-Z]?Z|WD\d+[A-Z]{2}[A-Z]?Z|HDW|HUH|HUS|MG\d|TOSHIBA (DT|HDW))/i.test(model.trim());
}
