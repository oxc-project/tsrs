// Each `true` in `relations` is a valid const assertion argument, so isConstContext checks its contextual type,
// `boolean | Relations<Post>`, with isConstTypeVariable. tsgo walks into the mapped type and computes the constraint of
// its type parameter, which instantiates `keyof Post`. Those instantiations count toward the TS2589 budget.
type Relations<E> = { [P in keyof E]?: E[P] extends object ? Relations<E[P]> | boolean : boolean };
interface FindOptions<E> { where?: Partial<E>; relations?: Relations<E> | string[] }
declare function find<E>(entity: new () => E, options: FindOptions<E>): E;
class Post { id = 1; title = "" }
class Tag { id = 1 }
class User { id = 1; name = ""; post = new Post(); tag = new Tag() }
export const user = find(User, { where: { id: 1 }, relations: { post: true, tag: true, name: true } });
