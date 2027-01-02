// Checking `entity` asks whether it is the target of an evolving-array operation. For an element assignment that
// relates the index type to number, which reduces EntityKey<T> and instantiates the conditional keys, even though
// `entity` is not an evolving array.
function assign<T>(entity: T, property: Property<T>, value: any) {
  entity[property.name] = value;
}
