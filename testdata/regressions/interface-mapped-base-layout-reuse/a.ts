// An interface extending an alias of a mapped type over a fixed object type, intersected with a function type, as
// vitest's `Assertion<T> extends VitestAssertion<Chai.Assertion, T>`: each type argument gets a base type whose
// members tsrs builds only when they are read (its member layout repeats the first instantiation's).
interface Chain {
  to: Chain;
  be: Chain;
  readonly deep: Chain;
  ok?: boolean;
  length: number;
  equal(value: unknown): void;
  [Symbol.iterator](): Iterator<string>;
}
type Wrapped<A, T> = {
  [K in keyof A]: A[K] extends Chain ? Assertion<T> : A[K] extends (...args: any[]) => any ? A[K] : Wrapped<A[K], T>;
} & ((type: string, message?: string) => Assertion);
interface Matchers<T> {
  toBe(expected: T): void;
  toEqual<E>(expected: E): void;
}
type Promisify<O> = {
  [K in keyof O]: O[K] extends (...args: infer A) => infer R ? Promisify<O[K]> & ((...args: A) => Promise<R>) : O[K];
};
interface Assertion<T = any> extends Wrapped<Chain, T>, Matchers<T> {
  not: Assertion<T>;
  resolves: Promisify<Assertion<T>>;
}
declare function expect<T>(actual: T): Assertion<T>;

expect(1).toBe("a");
expect({ a: 1 }).toEqual({ a: 2 });
expect("s").to.be.equal(1);
const n: string = expect(true).length;
const ok: boolean = expect(2).ok;
const deep: string = expect(3).deep;
const notDeep: Assertion<number> = expect("x").not.to;
type Keys = keyof Assertion<symbol>;
const key: Keys = "nope";
expect([1]).resolves.toBe(2);
expect(null).resolves.to.equal(1);
const wrapped: Wrapped<Chain, Date> = expect(new Date());
const fromWrapped: Assertion<RegExp> = wrapped;
const iter: Iterator<number> = expect(undefined)[Symbol.iterator]();
for (const k in expect(Symbol())) {
  const s: number = k;
}
const call: number = expect(0)("type");
const keyUnion: 1 = null! as Extract<keyof Assertion<boolean>, string>;
const valueUnion: 1 = null! as Wrapped<Chain, 1>[Exclude<keyof Chain, "equal" | typeof Symbol.iterator>];
