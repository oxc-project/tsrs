// Top-level consts shaped like Effect schemas (`NonNegativeInt.pipe(Schema.brand("Id"))`). Inferring `pipe`'s type
// argument skips the generic call `brand(...)` on the first pass, which leaves that call marked as being resolved.
// Every const here is first computed while another call is being resolved: `use(read())` below, and `use(...)` in
// the other files.
export interface Schema<A> {
  readonly _A: A;
  pipe<B>(f: (self: Schema<A>) => B): B;
}
export interface Branded<A, K extends string> {
  readonly value: A;
  readonly brand: K;
}
declare const base: Schema<number>;
declare function brand<K extends string>(key: K): <A>(self: Schema<A>) => Schema<Branded<A, K>>;
export declare function use<T>(value: T): T;

use(read());

function read() {
  return [
    Id0, Id1, Id2, Id3, Id4, Id5, Id6, Id7,
    Id8, Id9, Id10, Id11, Id12, Id13, Id14, Id15,
    Id16, Id17, Id18, Id19, Id20, Id21, Id22, Id23,
    Id24, Id25, Id26, Id27, Id28, Id29, Id30, Id31,
    Id32, Id33, Id34, Id35, Id36, Id37, Id38, Id39,
  ];
}

export const Id0 = base.pipe(brand("Id0"));
export const Id1 = base.pipe(brand("Id1"));
export const Id2 = base.pipe(brand("Id2"));
export const Id3 = base.pipe(brand("Id3"));
export const Id4 = base.pipe(brand("Id4"));
export const Id5 = base.pipe(brand("Id5"));
export const Id6 = base.pipe(brand("Id6"));
export const Id7 = base.pipe(brand("Id7"));
export const Id8 = base.pipe(brand("Id8"));
export const Id9 = base.pipe(brand("Id9"));
export const Id10 = base.pipe(brand("Id10"));
export const Id11 = base.pipe(brand("Id11"));
export const Id12 = base.pipe(brand("Id12"));
export const Id13 = base.pipe(brand("Id13"));
export const Id14 = base.pipe(brand("Id14"));
export const Id15 = base.pipe(brand("Id15"));
export const Id16 = base.pipe(brand("Id16"));
export const Id17 = base.pipe(brand("Id17"));
export const Id18 = base.pipe(brand("Id18"));
export const Id19 = base.pipe(brand("Id19"));
export const Id20 = base.pipe(brand("Id20"));
export const Id21 = base.pipe(brand("Id21"));
export const Id22 = base.pipe(brand("Id22"));
export const Id23 = base.pipe(brand("Id23"));
export const Id24 = base.pipe(brand("Id24"));
export const Id25 = base.pipe(brand("Id25"));
export const Id26 = base.pipe(brand("Id26"));
export const Id27 = base.pipe(brand("Id27"));
export const Id28 = base.pipe(brand("Id28"));
export const Id29 = base.pipe(brand("Id29"));
export const Id30 = base.pipe(brand("Id30"));
export const Id31 = base.pipe(brand("Id31"));
export const Id32 = base.pipe(brand("Id32"));
export const Id33 = base.pipe(brand("Id33"));
export const Id34 = base.pipe(brand("Id34"));
export const Id35 = base.pipe(brand("Id35"));
export const Id36 = base.pipe(brand("Id36"));
export const Id37 = base.pipe(brand("Id37"));
export const Id38 = base.pipe(brand("Id38"));
export const Id39 = base.pipe(brand("Id39"));
