import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const assetsDirectory = fileURLToPath(new URL("../dist/assets/", import.meta.url));
const bundle = readdirSync(assetsDirectory, { withFileTypes: true })
  .filter((entry) => entry.isFile())
  .map((entry) => readFileSync(join(assetsDirectory, entry.name), "utf8"))
  .join("\n");

for (const previewOnlyText of ["Preview visual states", "Show idle state", "island-preview"]) {
  if (bundle.includes(previewOnlyText)) {
    throw new Error(`Production bundle includes development preview text: ${previewOnlyText}`);
  }
}
