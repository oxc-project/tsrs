interface Base<T> { x: T; }
interface Self extends Base<Self> {}
class BaseClass<T> { x!: T; }
class SelfClass extends BaseClass<SelfClass> {}
export {};
