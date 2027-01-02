// Inferring from the alias's type arguments runs the deeply-nested test, which compares recursion identities with the
// members of the intersection `Omit<Opts<1>, "b"> & Partial<Pick<Opts<1>, "b">>`. tsgo walks the members in order and
// stops at the first that matches. The identity of an instantiated mapped member instantiates its modifiers type, so
// computing the identity of a member tsgo never reaches makes instantiations it does not.
interface Opts<T> { a: T; b: number; c: string }
type Options<O extends { b: unknown }> = Omit<O, "b"> & Partial<Pick<O, "b">>;
declare function use<A>(options: Options<{ a: A; b: number; c: string }>): A;
declare const options: Options<Opts<1>>;
export const a = use(options);
