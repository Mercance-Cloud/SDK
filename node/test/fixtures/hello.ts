import { App } from "../../src/index.ts";

const app = new App();
app.get("/hi", (c) => {
  console.log("a stray print"); // must go to stderr: stdout is the protocol
  c.string(200, "hi");
});
app.init(() => {
  console.log("an init print");
});
await app.run();
