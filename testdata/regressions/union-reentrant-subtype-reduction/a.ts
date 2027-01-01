declare const c: boolean;
declare const B_KEY: "b";
declare const t1: T1, t2: T2;
t2.a;
const outer = c ? t1 : t2;
const third = c ? t1 : t2;
const s: "x" = third.a;

interface Box { a: number; [k]: number; }
type T1 = { b: number; a: "x"; [key: `${keyof Box & string}_${string}`]: any };
type T2 = { b: number; a: "y" };
const k = makeKey();
function makeKey() {
  return (c ? t1 : t2) ? B_KEY : B_KEY;
}
