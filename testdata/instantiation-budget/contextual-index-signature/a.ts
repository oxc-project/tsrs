// No member of `Props` has `id` or `label`, so their contextual types come from the index signature. tsgo asks once
// per property whether each mapped member is generic, and each answer instantiates the member's `as` clause. Those
// instantiations count toward the TS2589 budget.
type Handlers<X> = { [K in keyof X as `on${Capitalize<K & string>}`]?: (value: X[K]) => void };
interface Pointer { click: number; hover: boolean }
interface Keyboard { press: string }
type Props = Handlers<Pointer> & Handlers<Keyboard> & { [key: string]: unknown };
export const props: Props = { id: 1, label: "a", onClick: () => {} };
