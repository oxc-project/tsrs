// The type of KEY reads `keyof Object` while the name of Object's member [KEY] is being worked out. The comparison in
// it must not fix the list of Object's names before "late" is one of them.
export const known = [
  (null! as Function).apply,
  (null! as CallableFunction).apply,
  (null! as NewableFunction).apply,
  {}.toString,
];

interface Options {
  a?: string;
  late?: string;
}
type A = { a: string };
type B = { a: string; b: string };

declare const a: A;
export const options: Options = a;
export const literal: { late?: string; a?: string } = a;

declare const KEY: ("toString" extends keyof Object ? 1 : 0) extends 1
  ? (B extends Options ? 1 : 0) extends 1
    ? "late"
    : never
  : never;

declare global {
  interface Object {
    [KEY]: number;
  }
}
