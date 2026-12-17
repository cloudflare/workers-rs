// How `cf dev` serves the Worker, through wrangler: worker-build builds it, in
// the mode cf dev runs in (`cf dev --mode <mode>`), and builds it again when a
// file in watchDir changes. The modules it writes are served as they are,
// without bundling.
import { defineWranglerConfig } from "wrangler/experimental-config";

export default defineWranglerConfig(({ mode }) => {
  if (mode !== undefined && !/^[\w.-]+$/.test(mode)) {
    throw new Error(`--mode ${JSON.stringify(mode)}: use letters, digits, "_", "." and "-"`);
  }
  return {
    build: {
      command: mode === undefined ? "worker-build --release" : `worker-build --release --mode '${mode}'`,
      watchDir: ["src", "Cargo.toml"],
    },
    noBundle: true,
    rules: [{ type: "ESModule", globs: ["**/*.js"] }],
    types: { generate: false },
  };
});
