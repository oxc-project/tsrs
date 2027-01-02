declare const c: boolean;
declare const B_KEY: "b";
declare const trigger: T;
trigger["a_1"];

type A = { a_1: number };
interface Box { a: number; [k]: number; }
type T = {
  b: number;
  [key: `${keyof Box & string}_${string}`]: string;
};
const k = makeKey();

function makeKey() {
  let x: T | A = null as any;
  if (c) {}
  if ("a_1" in x) {
    const n: number = x.a_1;
    if (c) return B_KEY;
    return x ? B_KEY : B_KEY;
  }
  return B_KEY;
}
