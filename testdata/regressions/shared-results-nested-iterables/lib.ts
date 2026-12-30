export declare function flat2<T>(a: Iterable<Iterable<Iterable<T>>>): T[];
export declare function groupBy<K, T>(a: Iterable<T>, f: (x: T) => K): Map<K, T[]>;
