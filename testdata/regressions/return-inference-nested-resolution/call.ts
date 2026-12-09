// `trivial`'s return type names none of its type parameters, so in --fast the walk from the contextual type
// `Context` to it has a step budget. It takes a few steps, but when call.ts is checked before heavy.ts its first step
// into `p` resolves `typeof heavy` and so checks `heavy`'s initializer, whose own walk is long. Only the budgeted
// walk's own steps count, so the call reports no TS2589 whichever file is checked first.
import type { Context } from "./heavy";
import { trivial } from "./trivial";

export const x: Context = trivial();
