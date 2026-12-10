// Records an exemplar first, so that every base below is looked up.
export {};
interface SeedKeys { s: string }
type SeedBase<O, T> = { [K in keyof O]: T };
interface SeedBox<T> extends SeedBase<SeedKeys, T> {}
declare const seed: SeedBox<number>;
seed.s;
