type U<T> = "a" | `${string & T}`;
interface B extends Box<U<B>> { x: number; }
interface Box<T> { v: T; }
