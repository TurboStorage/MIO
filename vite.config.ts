import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Vite 8 builds with Rolldown: chunks are set with build.rolldownOptions.output.codeSplitting (the old
// rollupOptions.output.manualChunks object form is removed). The vendor libraries are split into their own
// chunks so the app code and the libraries cache separately. The app's own chunks stay well under 500 kB because the
// views load lazily. The two library chunks cannot split further: three.js is one module (about 595 kB) and pixi is one
// module (about 584 kB). The warning limit is 600 kB, the smallest multiple of 50 kB above three.js.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1427, strictPort: true, watch: { ignored: ["**/src-tauri/**", "**/target-*/**"] } },
  build: {
    target: "es2022",
    chunkSizeWarningLimit: 600,
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: "react", test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/, priority: 30 },
            { name: "three", test: /node_modules[\\/]three[\\/]/, priority: 20 },
            { name: "pixi", test: /node_modules[\\/](pixi\.js|@pixi|earcut|tiny-lru|eventemitter3|colord|ismobilejs|parse-svg-path)[\\/]/, priority: 20 },
            { name: "vendor", test: /node_modules[\\/]/, priority: 10 },
            { name: "api", test: /[\\/]src[\\/]api\.ts$/, priority: 5 },
          ],
        },
      },
    },
  },
});
