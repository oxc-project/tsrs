export function f(x: string | number) {
  if (typeof x === "string") {
    const n: number = x;
    return n;
  }
  return 0;
}
