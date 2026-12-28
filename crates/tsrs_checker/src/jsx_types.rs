//! Non-function declarations of `jsx.go`.

use std::rc::Rc;

use crate::direct_bitflags as bitflags;

use crate::*;

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct JsxFlags: u32 {
        const None = 0;
        const IntrinsicNamedElement = 1 << 0; // An element from a named property of the JSX.IntrinsicElements interface
        const IntrinsicIndexedElement = 1 << 1; // An element inferred from the string index signature of the JSX.IntrinsicElements interface
        const IntrinsicElement = Self::IntrinsicNamedElement.bits() | Self::IntrinsicIndexedElement.bits();
    }
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum JsxReferenceKind {
    #[default]
    Component,
    Function,
    Mixed,
}

#[derive(Clone, Default)]
pub struct JsxElementLinks<'db, 'cx> {
    pub(crate) jsx_flags: Cell<JsxFlags>, // Flags for the JSX element
    pub(crate) resolved_jsx_element_attributes_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>, // Resolved element attributes type of a JSX opening-like element
    pub(crate) jsx_namespace: Cell<Option<P<'db, Symbol<'db>>>>, // Resolved JSX namespace symbol for this node
    pub(crate) jsx_implicit_import_container: Cell<Option<P<'db, Symbol<'db>>>>, // Resolved module symbol the implicit JSX import of this file should refer to
    pub(crate) first_jsx_tag_in_file: Cell<Option<P<'db, Node<'db>>>>, // The first JSX tag in the file
}

pub(crate) struct JsxNamesStruct<'db> {
    pub(crate) jsx: &'db str,
    pub(crate) intrinsic_elements: &'db str,
    pub(crate) element_class: &'db str,
    pub(crate) element_attributes_property_name_container: &'db str,
    pub(crate) element_children_attribute_name_container: &'db str,
    pub(crate) element: &'db str,
    pub(crate) element_type: &'db str,
    pub(crate) intrinsic_attributes: &'db str,
    pub(crate) intrinsic_class_attributes: &'db str,
    pub(crate) library_managed_attributes: &'db str,
}

pub(crate) static JSX_NAMES: JsxNamesStruct<'static> = JsxNamesStruct {
    jsx: "JSX",
    intrinsic_elements: "IntrinsicElements",
    element_class: "ElementClass",
    element_attributes_property_name_container: "ElementAttributesProperty",
    element_children_attribute_name_container: "ElementChildrenAttribute",
    element: "Element",
    element_type: "ElementType",
    intrinsic_attributes: "IntrinsicAttributes",
    intrinsic_class_attributes: "IntrinsicClassAttributes",
    library_managed_attributes: "LibraryManagedAttributes",
};

pub(crate) struct ReactNamesStruct<'db> {
    pub(crate) fragment: &'db str,
}

pub(crate) static REACT_NAMES: ReactNamesStruct<'static> =
    ReactNamesStruct { fragment: "Fragment" };

#[derive(Clone, Default)]
pub struct JsxElaborationElement<'db, 'cx> {
    pub(crate) error_node: Option<P<'db, Node<'db>>>,
    pub(crate) inner_expression: Option<P<'db, Node<'db>>>,
    pub(crate) name_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) create_diagnostic: Option<
        Rc<dyn Fn(&mut Checker<'db, 'cx>, P<'db, Node<'db>>) -> P<'db, Diagnostic<'db>> + 'cx>,
    >, // Optional: creates a custom diagnostic for this element
}
