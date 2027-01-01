export {};

type Copy<T> = { readonly [K in keyof T]: T[K] };
type Row<K> = Copy<{ kind: K; value: K }>;
declare const rows: Row<"a"> | Row<"b">;
const kind: "a" | "b" = rows.kind;
const value: "a" = rows.value;
rows.value = "b";
rows.absent;
const text: string = rows.toString();

type Getters<T> = {
    [K in keyof T as K extends string ? `get${Capitalize<K>}` : never]: () => T[K];
};
declare const read: Getters<Row<"a">> | Getters<Row<"b">>;
const both: "a" | "b" = read.getKind();
const wrong: "b" = read.getValue();

function inspect<T extends readonly [number, string]>(pair: Copy<T>) {
    const length: 2 = pair.length;
    const ok: string = pair[1];
    const fail: number = pair[1];
    return pair.map(x => x);
}

type Joined<K> = Row<K> & { extra: boolean };
declare const joined: Joined<"a">;
const compatible: { kind: "a"; extra: boolean } = joined;
const invalid: { value: "b"; extra: boolean } = joined;
type Impossible = Row<"a"> & Row<"b">;
declare const none: Impossible;
const empty: never = none;
none.kind;
