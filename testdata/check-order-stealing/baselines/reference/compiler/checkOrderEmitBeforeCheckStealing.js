//// [tests/cases/compiler/checkOrderEmitBeforeCheckStealing.ts] ////

//// [a.ts]
export const a = [1, 2, 3].map(n => n * 2);

//// [b.ts]
export function b<T>(x: T): T[] { return [x]; }

//// [c.ts]
export class C { m(): number { return 1; } }

//// [d.ts]
export const d = { x: [1], y: "y" };

//// [main.ts]
import { a } from "./a";
import { b } from "./b";
import { C } from "./c";
import { d } from "./d";
export const all = [a, b, C, d];

type NonOptionalKeys<T> = { [P in keyof T]: undefined extends T[P] ? never : P }[keyof T];
type Child<T> = { [P in NonOptionalKeys<T>]: T[P] }

export interface ListWidget {
    "type": "list",
    "each": Child<ListWidget>;
}

type ListChild = Child<ListWidget>

declare let x: ListChild;
x.type;


//// [a.js]
export const a = [1, 2, 3].map(n => n * 2);
//// [b.js]
export function b(x) { return [x]; }
//// [c.js]
export class C {
    m() { return 1; }
}
//// [d.js]
export const d = { x: [1], y: "y" };
//// [main.js]
import { a } from "./a";
import { b } from "./b";
import { C } from "./c";
import { d } from "./d";
export const all = [a, b, C, d];
x.type;


//// [a.d.ts]
export declare const a: number[];
//// [b.d.ts]
export declare function b<T>(x: T): T[];
//// [c.d.ts]
export declare class C {
    m(): number;
}
//// [d.d.ts]
export declare const d: {
    x: number[];
    y: string;
};
//// [main.d.ts]
import { b } from "./b";
import { C } from "./c";
export declare const all: (number[] | typeof b | typeof C | {
    x: number[];
    y: string;
})[];
type NonOptionalKeys<T> = {
    [P in keyof T]: undefined extends T[P] ? never : P;
}[keyof T];
type Child<T> = {
    [P in NonOptionalKeys<T>]: T[P];
};
export interface ListWidget {
    "type": "list";
    "each": Child<ListWidget>;
}
export {};
