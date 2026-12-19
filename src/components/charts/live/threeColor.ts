// three.js colour from a CSS token. THREE.Color has no alpha channel, so an rgba() token (the --line grid colour is one)
// used to be passed straight in and its alpha ignored, with a console warning on every rebuild. Every live 3D material
// takes its colour and opacity through this helper instead: the hex goes to the colour, the alpha goes to `opacity`.
import * as THREE from "three";
import { cssColor } from "./color";

export function threeColor(css: string): { color: THREE.Color; alpha: number } {
  const { hex, alpha } = cssColor(css);
  return { color: new THREE.Color(hex), alpha };
}

/** A line material for a CSS token. `opacity` scales the token's own alpha; the material is transparent whenever the result is below 1. */
export function lineMaterial(css: string, opacity = 1): THREE.LineBasicMaterial {
  const { color, alpha } = threeColor(css);
  const o = alpha * opacity;
  return new THREE.LineBasicMaterial({ color, transparent: o < 1, opacity: o });
}
