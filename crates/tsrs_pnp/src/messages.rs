//! The diagnostics the `PnP` resolver raises.
//!
//! The catalog in `tsrs_diagnostics` is generated from the pinned microsoft/TypeScript checkout
//! (`tools/gen-diagnostics/gen.mjs`), which has no `PnP` messages: the `PnP` work lives on an unmerged
//! branch, so codes 20001-20008 are declared here. Code, key and text are that branch's, verbatim,
//! so a later port can move them into the catalog unchanged; the Rust constant names are shortened
//! for readability.

/// One `PnP` diagnostic. `text` uses the catalog's `{n}` placeholders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnpMessage {
    pub code: i32,
    pub key: &'static str,
    pub text: &'static str,
}

pub static APPLICATION_ACCESSED_NODE_BUILTIN: PnpMessage = PnpMessage {
    code: 20001,
    key: "Your_application_tried_to_access_0_While_this_module_is_usually_interpreted_as_a_Node_builtin_your_r_20001",
    text: "Your application tried to access '{0}'. While this module is usually interpreted as a Node builtin, your resolver is running inside a non-Node resolution context where such builtins are ignored. Since '{0}' isn't otherwise declared in your dependencies, this makes the require call ambiguous and unsound.\n\nRequired package: {0}{1}\nRequired by: {2}",
};

pub static X_ACCESSED_NODE_BUILTIN: PnpMessage = PnpMessage {
    code: 20002,
    key: "_0_tried_to_access_1_While_this_module_is_usually_interpreted_as_a_Node_builtin_your_resolver_is_run_20002",
    text: "{0} tried to access '{1}'. While this module is usually interpreted as a Node builtin, your resolver is running inside a non-Node resolution context where such builtins are ignored. Since '{1}' isn't otherwise declared in {0}'s dependencies, this makes the require call ambiguous and unsound.\n\nRequired package: {1}{2}\nRequired by: {3}",
};

pub static APPLICATION_ACCESSED_UNDECLARED_PACKAGE: PnpMessage = PnpMessage {
    code: 20003,
    key: "Your_application_tried_to_access_0_but_it_isn_t_declared_in_your_dependencies_this_makes_the_require_20003",
    text: "Your application tried to access '{0}', but it isn't declared in your dependencies; this makes the require call ambiguous and unsound.\n\nRequired package: {0}{1}\nRequired by: {2}",
};

pub static APPLICATION_ACCESSED_UNSATISFIED_PEER_DEPENDENCY: PnpMessage = PnpMessage {
    code: 20004,
    key: "Your_application_tried_to_access_0_a_peer_dependency_this_isn_t_allowed_as_there_is_no_ancestor_to_s_20004",
    text: "Your application tried to access '{0}' (a peer dependency); this isn't allowed as there is no ancestor to satisfy the requirement. Use a devDependency if needed.\n\nRequired package: {0}\nRequired by: {1}",
};

pub static X_ACCESSED_UNPROVIDED_PEER_DEPENDENCY: PnpMessage = PnpMessage {
    code: 20005,
    key: "_0_tried_to_access_1_a_peer_dependency_but_it_isn_t_provided_by_its_ancestors_Slashyour_application__20005",
    text: "{0} tried to access '{1}' (a peer dependency) but it isn't provided by its ancestors/your application; this makes the require call ambiguous and unsound.\n\nRequired package: {1}\nRequired by: {2}",
};

pub static NO_PACKAGE_FOUND_FOR_PATH: PnpMessage = PnpMessage {
    code: 20006,
    key: "no_package_found_for_path_0_20006",
    text: "no package found for path '{0}'",
};

pub static EMPTY_SPECIFIER: PnpMessage = PnpMessage {
    code: 20007,
    key: "Empty_specifier_Colon_0_20007",
    text: "Empty specifier: '{0}'",
};

pub static INVALID_SPECIFIER: PnpMessage = PnpMessage {
    code: 20008,
    key: "Invalid_specifier_Colon_0_20008",
    text: "Invalid specifier: '{0}'",
};
