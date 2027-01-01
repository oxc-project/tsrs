declare const c: boolean;
declare const B_KEY: "b";
declare const t1: T1, t2: T2;
declare const _u: T1 | T2;
declare const _tb: `b_${string}`;
declare const _x: "x";
declare const _y: "y";
const _mk = makeKey;
t2.a;
const outer = c ? t1 : t2;
const third = c ? t1 : t2;
const s: "x" = third.a;

type T1 = { b: number; a: "x"; [key: `${typeof k}_${string}`]: any };
type T2 = { b: number; a: "y" };
const k = makeKey();
function makeKey() {
  return (c ? t1 : t2) ? B_KEY : B_KEY;
}
