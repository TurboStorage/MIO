// Which view a live 3D chart shows: the 3D stage, or a 2D message when WebGL2 is missing or fails to start. Pure, so
// node tests can check the fallback without a browser. The message names the chart and says where the numbers are.
export type LiveMode = { kind: "3d" } | { kind: "message"; text: string };

export function liveMode(webgl2: boolean, chartName: string): LiveMode {
  if (webgl2) return { kind: "3d" };
  return {
    kind: "message",
    text: `${chartName}: the 3D view needs WebGL2, which this browser did not provide. The 2D summary and the numbers below still show the same data.`,
  };
}
