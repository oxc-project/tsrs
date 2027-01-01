type Index =
    | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10
    | 11 | 12 | 13 | 14 | 15 | 16 | 17 | 18 | 19 | 20
    | 21 | 22 | 23 | 24 | 25 | 26 | 27 | 28 | 29 | 30
    | 31 | 32 | 33 | 34 | 35 | 36 | 37 | 38 | 39 | 40;

interface First {
    get item(): "first";
    set item(value: string);
    data: { id: number };
    next?: First;
    get label(): string;
    set label(value: string);
}
declare const head: First;
const initial: "first" = head.item;

type Entry<N extends number> = {
    get item(): N extends 40 ? "last" : "middle";
    set item(value: string | number);
    data: N extends 40 ? { end: true } : { name: string };
    next?: Entry<N>;
    index: N;
};
type Entries = { [N in Index]: Entry<N> }[Index];
type All<T> = (T extends unknown ? (x: T) => void : never) extends
    (x: infer R) => void ? R : never;

declare let choice: First | Entries;
const read: "first" | "middle" | "last" = choice.item;
const incomplete: "first" | "middle" = choice.item;
choice.item = 42;
choice.item = false;
const leaf: { id: number } | { name: string } | { end: true } = choice.data;
const chained: "first" = choice.next!.item;

type Piece<N extends Index> = {
    data: Entry<N>["data"];
    get label(): string;
    set label(value: N extends 40 ? string : string | number);
};
type Pieces = { [N in Index]: Piece<N> }[Index];
declare let one: First | Pieces;
const common: string = one.label;
one.label = 42;

declare let combined: First & All<Pieces>;
const joined: { id: number; name: string; end: true } = combined.data;
const end: false = combined.data.end;
const label: string = combined.label;
combined.label = "ok";
combined.label = 42;

declare const distinct: Entries;
const unique: 1 = distinct.index;
