interface FromA { fromA: number; }
interface FromB { fromB: string; }
interface FromIdx { fromIdx: boolean; }
interface Box<T> { v: T; }
type ForceEval<T, K extends keyof T> = T[K] extends never ? Box<1> : Box<2>;
type ReadB<T, K extends keyof T> = T[K] & {};
