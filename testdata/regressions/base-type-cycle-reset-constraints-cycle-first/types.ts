type Dict = { [k: string]: Box<1> };
interface Box<T> { }
type RequireString<T extends string> = T;
