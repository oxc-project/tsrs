// @target: es2015
// @declaration: true
// @checkOrder: default

// checkOrderEmitBeforeCheck.ts behind four other files of one checker's group:
// main.ts comes last in program order, where another checker could take it
// after its own checker emitted it. Checking it there would report the
// circularity where a fresh checker does.

// @filename: a.ts
export const a = [1, 2, 3].map(n => n * 2);

// @filename: b.ts
export function b<T>(x: T): T[] { return [x]; }

// @filename: c.ts
export class C { m(): number { return 1; } }

// @filename: d.ts
export const d = { x: [1], y: "y" };

// @filename: main.ts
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
