// "x1" starts like the template, so only B tells whether the template covers it, and B's base types aren't known yet
type U<T> = "x1" | "y" | `x${string & T}`;
interface B extends Box<U<B>> { x: number; }
interface Box<T> { v: T; }
