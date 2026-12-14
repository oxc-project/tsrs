const make = () => class { private value = 1 };
namespace Internal {
    // @ts-expect-error This invalid assignment still makes the outer declaration visible.
    export = make;
}
