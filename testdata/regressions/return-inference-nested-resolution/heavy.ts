// Checking `heavy` infers `plugin`'s type argument from the contextual type `AnyApp | Promise<AnyApp>` to its return
// type, which names `T`: that walk has no budget, and it compares the two copies of `App` member by member. `take` is
// generic so that `heavy`'s type comes from checking the call, not from a single non-generic signature's return type.
// The import of "./call" puts call.ts before this file, so with tsconfig.json call.ts is checked first.
import type { AnyApp } from "kit";
import { plugin } from "plugin";
import "./call";

declare function take<A>(app: AnyApp | Promise<AnyApp>, extra?: A): string;

export const heavy = take(plugin());
export type Context = { p: typeof heavy; q: number };
