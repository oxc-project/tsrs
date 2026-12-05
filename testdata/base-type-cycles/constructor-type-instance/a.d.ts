type NewB = new () => B;
interface A extends InstanceType<NewB> { a: "fromA"; }
