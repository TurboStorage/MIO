// WebGL canvases lose their pixels once the frame is shown, unless the context keeps its drawing buffer. Screenshots read
// those pixels at capture time, so every WebGL context created in the app keeps the buffer. Import this module before any
// chart is created (main.tsx does). The cost is a copy of the frame buffer per frame on the GPU; the charts are few.
const PATCHED = Symbol.for("mapio.webglPreserveDrawingBuffer");

type GetContext = HTMLCanvasElement["getContext"];

if (typeof HTMLCanvasElement !== "undefined" && !(HTMLCanvasElement.prototype as unknown as Record<symbol, boolean>)[PATCHED]) {
  const original: GetContext = HTMLCanvasElement.prototype.getContext;
  const patched = function (this: HTMLCanvasElement, type: string, attrs?: unknown) {
    const webgl = type === "webgl" || type === "webgl2" || type === "experimental-webgl";
    if (!webgl) return (original as (t: string, a?: unknown) => unknown).call(this, type, attrs);
    const merged = { ...((attrs as Record<string, unknown> | undefined) ?? {}), preserveDrawingBuffer: true };
    return (original as (t: string, a?: unknown) => unknown).call(this, type, merged);
  } as unknown as GetContext;
  HTMLCanvasElement.prototype.getContext = patched;
  (HTMLCanvasElement.prototype as unknown as Record<symbol, boolean>)[PATCHED] = true;
}

export {};
