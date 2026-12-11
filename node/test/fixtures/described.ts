import { App } from "../../src/index.ts";

const app = new App();
app.get("/users/:id", (c) => c.string(200, "user " + c.params.id));
app.cors({ origins: ["https://app.example.com"], methods: ["GET"] });
await app.run();
