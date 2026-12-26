abstract class Codec<O extends object = object> {
    declare owner: App<this>;
    declare options: O;
}
class Registry<D extends Codec> {
    constructor(readonly parent: App<D>) {}
    value<U>(): U { throw 0; }
}
abstract class Base<D extends Codec> {
    declare readonly codec: D;
    readonly registry = new Registry<D>(this);
    readonly invalid = new Registry<D>(123);
}
class App<D extends Codec = Codec> extends Base<D> {}
class Concrete extends Codec<{ raw: string }> { declare detail: 1; }
declare let small: App<Concrete>, wide: App;
