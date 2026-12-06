import * as ns from "./reexports";

declare const Base: new () => typeof ns;
class Derived extends Base {}

declare const value: Derived;
const copy = { ...value };
const n: number = value.x;
const m: number = copy.x;
