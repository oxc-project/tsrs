interface Base { base: string; }
type Choose<X> = Base;
interface Target<T> {
  p0: number;
  p1: number;
  p2: number;
  p3: number;
  p4: number;
  p5: number;
  p6: number;
  p7: number;
  p8: number;
  p9: number;
  p10: number;
  p11: number;
  p12: number;
  p13: number;
  p14: number;
  p15: number;
  base?: T;
}
declare function ask<T>(x: Target<T>): T;
interface Sub extends Choose<[typeof x1, typeof x2]> {
  p0: number;
  p1: number;
  p2: number;
  p3: number;
  p4: number;
  p5: number;
  p6: number;
  p7: number;
  p8: number;
  p9: number;
  p10: number;
  p11: number;
  p12: number;
  p13: number;
  p14: number;
  p15: number;
}
const x1 = ask(null! as Sub);
const x2 = ask(null! as Sub);
const after = ask(null! as Sub);
const ok: string = after;
const bad: number = after;
