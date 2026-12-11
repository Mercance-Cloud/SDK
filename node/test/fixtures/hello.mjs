// The same service as hello.ts, but on the built JavaScript in dist/: no TypeScript support is needed to run it.
import { App } from "../../dist/index.js";

const app = new App();
app.get("/hi", (c) => {
  console.log("a stray print");
  c.string(200, "hi");
});
await app.run();
