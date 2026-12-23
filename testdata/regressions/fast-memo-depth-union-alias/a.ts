interface B<T> { v: T }
interface P<X, Y, Z> { x: X; y: Y; z: Z }
type U<S extends string> = Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<Uppercase<Lowercase<S>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>;
type A<S extends string> = U<S> | `${S}a` | `${S}b` | `${S}c` | `${S}d` | `${S}e` | `${S}f` | `${S}g` | `${S}h`;
type M<S extends string> = {
  [K in "k1" | "k2" | "z" as [K] extends ["z"]
    ? (S extends any ? B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<A<S>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>> : never) extends B<any> ? K : never
    : (S extends any ? B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<B<P<K, U<S>, B<B<B<B<B<B<B<B<B<B<B<B<A<S>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>>> : never) extends B<any> ? K : never]: K;
};
declare const m: M<"a">;
export const v = m.k1;
