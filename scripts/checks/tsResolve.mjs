// Lets the node-run checks import the app's TypeScript sources, which import each other without file extensions
// (as the bundler wants). Registers a resolve hook that retries a failed relative specifier with .ts, .tsx and
// /index.ts. Import this file first, then `await import()` the sources (static imports would run before the hook).
import { register } from "node:module";

const hooks = `
export async function resolve(specifier, context, next) {
  try {
    return await next(specifier, context);
  } catch (e) {
    if (e && (e.code === "ERR_MODULE_NOT_FOUND" || e.code === "ERR_UNSUPPORTED_DIR_IMPORT") && /^[.][.]?[/]/.test(specifier) && !/[.][a-z]+$/i.test(specifier)) {
      for (const tail of [".ts", ".tsx", "/index.ts", "/index.tsx"]) {
        try { return await next(specifier + tail, context); } catch {}
      }
    }
    throw e;
  }
}`;
register("data:text/javascript," + encodeURIComponent(hooks), import.meta.url);
