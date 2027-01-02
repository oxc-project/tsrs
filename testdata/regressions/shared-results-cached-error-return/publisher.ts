import { f } from "./lib";
async function warm() {}
warm();
f();
g();
export function g() { return !f(); }
