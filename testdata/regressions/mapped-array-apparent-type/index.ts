// A mapped type over a type parameter with an array constraint has the members of an array, on every read.
type Boxes<T> = { [K in keyof T]: { value: T[K] } };

function read<T extends unknown[]>(boxes: Boxes<T>) {
    const first = boxes.length;
    const again = boxes.length;
    boxes.map(box => box);
    boxes.filter(box => box);
    boxes.missing;
    boxes.absent;
    const list: { length: number } = boxes;
    const items: readonly unknown[] = boxes;
    const wrong: { length: string } = boxes;
    for (const box of boxes) box.value;
    const [head] = boxes;
    return { first, again, list, items, wrong, head };
}

function tuple<T extends readonly [string, ...number[]]>(boxes: Boxes<T>) {
    boxes[0].value;
    boxes.length;
    boxes.at(0);
    boxes.push(1);
    const list: readonly { value: unknown }[] = boxes;
    const pair: readonly [{ value: string }, ...unknown[]] = boxes;
    return [list, pair];
}

function object<T extends { a: string }>(boxes: Boxes<T>) {
    boxes.a.value;
    boxes.a;
    boxes.b;
    boxes.length;
}

function infer<U>(list: readonly { value: U }[]): U { return list[0]!.value; }
function through<T extends string[]>(boxes: Boxes<T>) {
    const one: string = infer(boxes);
    const two: number = infer(boxes);
    const { length } = boxes;
    const copy = [...boxes, ...boxes];
    const three: number = copy;
    return [one, two, three, length];
}
