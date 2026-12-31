// Rust AST code generator: reads ts-ref/tools/scripts/tsc/ast.json (via a copy of the Go generator's
// schema.ts) and writes crates/tsrs_ast/src/generated.rs, the Rust counterpart of ast_generated.go.
//
// Usage: node tools/gen-ast/gen-ast.ts
//
// Emits node data structs, base structs, the NodeData enum and its NodeDataTag (the data struct of a node is
// co-allocated right after its header, see `NodeAlloc` in ast.rs), NodeFactory::new_*/update_* constructors,
// Node::as_* casts, is_* predicates, for_each_child/visit_each_child/clone_node, per-struct field getters,
// the Node-level base accessors (declaration_data(), name(), modifiers(), ...) and the kind alias guards.
// Subtree facts, the encoder and TS output are intentionally not generated.

import * as fs from "node:fs";
import * as path from "node:path";
import type { MemberInfo, NodeType } from "./schema.ts";
import { api, kindGuardName } from "./schema.ts";
import { screamingSnakeCase, rustSurface } from "../lib/rust-names.mjs";

const root = path.resolve(import.meta.dirname, "../..");
const outPath = path.join(root, "crates/tsrs_ast/src/generated.rs");

// Rust implementation surface; schema fields and numeric values remain unchanged.
const SURFACE = [
    ["","field","ArrowFunction","body_base declaration_base flow_node_base modifiers_base"],
    ["","field","BigIntLiteral","literal_like_node_base"],
    ["","field","BinaryExpression","declaration_base modifiers_base"],
    ["","field","BindingElement","declaration_base exportable_base flow_node_base"],
    ["","field","Block","flow_node_base locals_container_base"],
    ["","field","BreakStatement","flow_node_base"],
    ["","field","CallExpression","declaration_base"],
    ["","field","CallSignatureDeclaration","declaration_base function_like_base"],
    ["","field","CaseBlock","locals_container_base"],
    ["","field","CatchClause","locals_container_base"],
    ["","field","ClassDeclaration","declaration_base flow_node_base"],
    ["","field","ClassExpression","declaration_base"],
    ["","field","ClassLikeBase","exportable_base locals_container_base modifiers_base name"],
    ["","field","ClassStaticBlockDeclaration","declaration_base locals_container_base modifiers_base"],
    ["","field","ConditionalExpression","colon_token"],
    ["","field","ConditionalTypeNode","locals_container_base"],
    ["","field","ConstructorDeclaration","body_base declaration_base modifiers_base"],
    ["","field","ConstructorTypeNode","declaration_base function_like_base modifiers_base"],
    ["","field","ConstructSignatureDeclaration","declaration_base function_like_base"],
    ["","field","ContinueStatement","flow_node_base"],
    ["","field","DebuggerStatement","flow_node_base"],
    ["","field","DoStatement","iteration_statement_base"],
    ["","field","ElementAccessExpression","flow_node_base"],
    ["","field","EmptyStatement","flow_node_base"],
    ["","field","EnumDeclaration","declaration_base exportable_base flow_node_base modifiers_base"],
    ["","field","EnumMember","declaration_base named_member_base"],
    ["","field","ExportAssignment","declaration_base flow_node_base modifiers_base"],
    ["","field","ExportDeclaration","declaration_base flow_node_base modifiers_base"],
    ["","field","ExportSpecifier","declaration_base exportable_base"],
    ["","field","ExpressionStatement","flow_node_base"],
    ["","field","ForInOrOfStatement","flow_node_base locals_container_base"],
    ["","field","ForStatement","iteration_statement_base locals_container_base"],
    ["","field","FunctionDeclaration","declaration_base exportable_base flow_node_base function_like_base modifiers_base name return_flow_node"],
    ["","field","FunctionExpression","declaration_base flow_node_base function_like_base modifiers_base name return_flow_node"],
    ["","field","FunctionLikeBase","locals_container_base"],
    ["","field","FunctionTypeNode","declaration_base function_like_base modifiers_base"],
    ["","field","GetAccessorDeclaration","body_base declaration_base flow_node_base function_like_base named_member_base"],
    ["","field","IfStatement","flow_node_base"],
    ["","field","ImportAttributes","multi_line"],
    ["","field","ImportClause","declaration_base exportable_base"],
    ["","field","ImportDeclaration","declaration_base flow_node_base modifiers_base"],
    ["","field","ImportEqualsDeclaration","declaration_base exportable_base flow_node_base modifiers_base"],
    ["","field","ImportSpecifier","declaration_base exportable_base name"],
    ["","field","ImportTypeNode","node_with_type_arguments_base"],
    ["","field","IndexSignatureDeclaration","declaration_base modifiers_base"],
    ["","field","InterfaceDeclaration","declaration_base exportable_base flow_node_base modifiers_base"],
    ["","field","IterationStatementBase","flow_node_base statement"],
    ["","field","JSDocCallbackTag","name"],
    ["","field","JSDocCommentBase","text"],
    ["","field","JSDocLink","name"],
    ["pub(crate)","field","JSDocLink","jsdoc_comment_base"],
    ["","field","JSDocLinkCode","name"],
    ["pub(crate)","field","JSDocLinkCode","jsdoc_comment_base"],
    ["","field","JSDocLinkPlain","name"],
    ["pub(crate)","field","JSDocLinkPlain","jsdoc_comment_base"],
    ["","field","JSDocNameReference","name"],
    ["","field","JSDocSignature","declaration_base"],
    ["pub(crate)","field","JSDocText","jsdoc_comment_base"],
    ["","field","JSDocTypedefTag","name"],
    ["","field","JSDocTypeLiteral","declaration_base"],
    ["","field","JsxAttribute","declaration_base"],
    ["","field","JsxAttributes","declaration_base"],
    ["","field","JsxSpreadAttribute","declaration_base"],
    ["","field","JsxText","literal_like_node_base"],
    ["","field","KeywordExpression","flow_node_base"],
    ["","field","LabeledStatement","flow_node_base"],
    ["","field","MappedTypeNode","declaration_base locals_container_base"],
    ["","field","MetaProperty","flow_node_base"],
    ["","field","MethodDeclaration","declaration_base flow_node_base function_like_base"],
    ["","field","MethodSignatureDeclaration","declaration_base function_like_base named_member_base"],
    ["","field","MissingDeclaration","declaration_base flow_node_base modifiers_base"],
    ["","field","ModifiersBase","modifiers"],
    ["","field","ModuleBlock","flow_node_base"],
    ["","field","ModuleDeclaration","body_base declaration_base exportable_base flow_node_base locals_container_base modifiers_base name"],
    ["","field","NamedMemberBase","modifiers_base name"],
    ["","field","NamedTupleMember","declaration_base name"],
    ["","field","NamespaceExport","declaration_base name"],
    ["","field","NamespaceExportDeclaration","declaration_base flow_node_base modifiers_base name"],
    ["","field","NamespaceImport","declaration_base exportable_base name"],
    ["","field","NewExpression","type_arguments"],
    ["","field","NodeWithTypeArgumentsBase","type_arguments"],
    ["","field","NoSubstitutionTemplateLiteral","declaration_base template_literal_like_node_base"],
    ["","field","NotEmittedStatement","flow_node_base"],
    ["","field","NotEmittedTypeElement","declaration_base"],
    ["","field","ObjectLiteralExpression","declaration_base"],
    ["","field","ParameterDeclaration","declaration_base modifiers_base"],
    ["","field","PrivateIdentifier","text"],
    ["","field","PropertyAccessExpression","flow_node_base"],
    ["","field","PropertyAssignment","declaration_base"],
    ["","field","PropertyDeclaration","declaration_base"],
    ["","field","PropertySignatureDeclaration","initializer named_member_base"],
    ["","field","QualifiedName","flow_node_base"],
    ["","field","RegularExpressionLiteral","literal_like_node_base"],
    ["","field","ReturnStatement","flow_node_base"],
    ["","field","SemicolonClassElement","declaration_base"],
    ["","field","SetAccessorDeclaration","body_base declaration_base flow_node_base function_like_base named_member_base"],
    ["","field","ShorthandPropertyAssignment","declaration_base"],
    ["","field","SpreadAssignment","declaration_base"],
    ["","field","SwitchStatement","flow_node_base"],
    ["","field","TemplateHead","template_literal_like_node_base"],
    ["","field","TemplateMiddle","template_literal_like_node_base"],
    ["","field","TemplateTail","template_literal_like_node_base"],
    ["","field","ThrowStatement","flow_node_base"],
    ["","field","TryStatement","flow_node_base"],
    ["","field","TypeAliasDeclaration","declaration_base exportable_base flow_node_base locals_container_base modifiers_base name"],
    ["","field","TypeLiteralNode","declaration_base"],
    ["","field","TypeParameterDeclaration","declaration_base modifiers_base"],
    ["","field","TypeQueryNode","node_with_type_arguments_base"],
    ["","field","VariableDeclaration","declaration_base exportable_base"],
    ["","field","VariableStatement","flow_node_base modifiers_base"],
    ["","field","WhileStatement","iteration_statement_base"],
    ["","field","WithStatement","flow_node_base"],
    ["","fn","ArrayLiteralExpression","clone_node for_each_child visit_each_child"],
    ["","fn","ArrayTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","ArrowFunction","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","AsExpression","clone_node for_each_child visit_each_child"],
    ["","fn","AwaitExpression","clone_node for_each_child visit_each_child"],
    ["","fn","BigIntLiteral","clone_node"],
    ["","fn","BinaryExpression","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","BindingElement","clone_node for_each_child visit_each_child"],
    ["","fn","BindingPattern","clone_node for_each_child visit_each_child"],
    ["","fn","Block","clone_node for_each_child visit_each_child"],
    ["","fn","BreakStatement","clone_node for_each_child visit_each_child"],
    ["","fn","CallExpression","clone_node for_each_child visit_each_child"],
    ["","fn","CallSignatureDeclaration","clone_node for_each_child visit_each_child"],
    ["","fn","CaseBlock","clone_node for_each_child visit_each_child"],
    ["","fn","CaseClause","clone_node for_each_child visit_each_child"],
    ["","fn","CatchClause","clone_node for_each_child visit_each_child"],
    ["","fn","ClassDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ClassExpression","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ClassStaticBlockDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ComputedPropertyName","clone_node for_each_child visit_each_child"],
    ["","fn","ConditionalExpression","clone_node for_each_child visit_each_child"],
    ["","fn","ConditionalTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","ConstructorDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ConstructorTypeNode","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ConstructSignatureDeclaration","clone_node for_each_child visit_each_child"],
    ["","fn","ContinueStatement","clone_node for_each_child visit_each_child"],
    ["","fn","DebuggerStatement","clone_node"],
    ["","fn","Decorator","clone_node for_each_child visit_each_child"],
    ["","fn","DefaultClause","clone_node for_each_child visit_each_child"],
    ["","fn","DeleteExpression","clone_node for_each_child visit_each_child"],
    ["","fn","DoStatement","clone_node for_each_child visit_each_child"],
    ["","fn","ElementAccessExpression","clone_node for_each_child visit_each_child"],
    ["","fn","EmptyStatement","clone_node"],
    ["","fn","EnumDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","EnumMember","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ExportAssignment","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ExportDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ExportSpecifier","clone_node for_each_child visit_each_child"],
    ["","fn","ExpressionStatement","clone_node for_each_child visit_each_child"],
    ["","fn","ExpressionWithTypeArguments","clone_node for_each_child visit_each_child"],
    ["","fn","ExternalModuleReference","clone_node for_each_child visit_each_child"],
    ["","fn","ForInOrOfStatement","clone_node for_each_child visit_each_child"],
    ["","fn","ForStatement","clone_node for_each_child visit_each_child"],
    ["","fn","FunctionDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","FunctionExpression","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","FunctionTypeNode","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","GetAccessorDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","HeritageClause","clone_node for_each_child visit_each_child"],
    ["","fn","IfStatement","clone_node for_each_child visit_each_child"],
    ["","fn","ImportAttribute","clone_node for_each_child visit_each_child"],
    ["","fn","ImportAttributes","clone_node for_each_child visit_each_child"],
    ["","fn","ImportClause","clone_node for_each_child visit_each_child"],
    ["","fn","ImportDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ImportEqualsDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ImportSpecifier","clone_node for_each_child visit_each_child"],
    ["","fn","ImportTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","IndexedAccessTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","IndexSignatureDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","InferTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","InterfaceDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","IntersectionTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","JSDoc","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocAllType","clone_node"],
    ["","fn","JSDocAugmentsTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocCallbackTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocDeprecatedTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocImplementsTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocImportTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocLink","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocLinkCode","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocLinkPlain","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocNameReference","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocNonNullableType","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocNullableType","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocOptionalType","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocOverloadTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocOverrideTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocParameterOrPropertyTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocPrivateTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocProtectedTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocPublicTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocReadonlyTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocReturnTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocSatisfiesTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocSeeTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocSignature","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocTemplateTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocText","clone_node"],
    ["","fn","JSDocThisTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocThrowsTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocTypedefTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocTypeExpression","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocTypeLiteral","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocTypeTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocUnknownTag","clone_node for_each_child visit_each_child"],
    ["","fn","JSDocVariadicType","clone_node for_each_child visit_each_child"],
    ["","fn","JsxAttribute","clone_node for_each_child visit_each_child"],
    ["","fn","JsxAttributes","clone_node for_each_child visit_each_child"],
    ["","fn","JsxClosingElement","clone_node for_each_child visit_each_child"],
    ["","fn","JsxClosingFragment","clone_node"],
    ["","fn","JsxElement","clone_node for_each_child visit_each_child"],
    ["","fn","JsxExpression","clone_node for_each_child visit_each_child"],
    ["","fn","JsxFragment","clone_node for_each_child visit_each_child"],
    ["","fn","JsxNamespacedName","clone_node for_each_child visit_each_child"],
    ["","fn","JsxOpeningElement","clone_node for_each_child visit_each_child"],
    ["","fn","JsxOpeningFragment","clone_node"],
    ["","fn","JsxSelfClosingElement","clone_node for_each_child visit_each_child"],
    ["","fn","JsxSpreadAttribute","clone_node for_each_child visit_each_child"],
    ["","fn","JsxText","clone_node"],
    ["","fn","KeywordExpression","clone_node"],
    ["","fn","KeywordTypeNode","clone_node"],
    ["","fn","LabeledStatement","clone_node for_each_child visit_each_child"],
    ["","fn","LiteralTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","MappedTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","MetaProperty","clone_node for_each_child visit_each_child"],
    ["","fn","MethodDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","MethodSignatureDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","MissingDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ModuleBlock","clone_node for_each_child visit_each_child"],
    ["","fn","ModuleDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","NamedExports","clone_node for_each_child visit_each_child"],
    ["","fn","NamedImports","clone_node for_each_child visit_each_child"],
    ["","fn","NamedTupleMember","clone_node for_each_child visit_each_child"],
    ["","fn","NamespaceExport","clone_node for_each_child visit_each_child"],
    ["","fn","NamespaceExportDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","NamespaceImport","clone_node for_each_child visit_each_child"],
    ["","fn","NewExpression","clone_node for_each_child visit_each_child"],
    ["","fn","NodeFactory","update_array_type_node update_await_expression update_binding_pattern update_break_statement update_case_block update_class_static_block_declaration update_continue_statement update_decorator update_delete_expression update_export_specifier update_import_attribute update_import_attributes update_infer_type_node update_intersection_type_node update_jsdoc update_jsdoc_augments_tag update_jsdoc_callback_tag update_jsdoc_deprecated_tag update_jsdoc_implements_tag update_jsdoc_import_tag update_jsdoc_link update_jsdoc_link_code update_jsdoc_link_plain update_jsdoc_name_reference update_jsdoc_non_nullable_type update_jsdoc_nullable_type update_jsdoc_optional_type update_jsdoc_overload_tag update_jsdoc_override_tag update_jsdoc_private_tag update_jsdoc_protected_tag update_jsdoc_public_tag update_jsdoc_readonly_tag update_jsdoc_return_tag update_jsdoc_satisfies_tag update_jsdoc_see_tag update_jsdoc_template_tag update_jsdoc_this_tag update_jsdoc_throws_tag update_jsdoc_type_expression update_jsdoc_type_literal update_jsdoc_type_tag update_jsdoc_typedef_tag update_jsdoc_unknown_tag update_jsdoc_variadic_type update_jsx_attribute update_jsx_attributes update_jsx_closing_element update_jsx_element update_jsx_expression update_jsx_fragment update_jsx_namespaced_name update_jsx_spread_attribute update_meta_property update_missing_declaration update_named_tuple_member update_namespace_export update_namespace_export_declaration update_namespace_import update_optional_type_node update_parenthesized_type_node update_qualified_name update_rest_type_node update_syntax_list update_synthetic_expression update_synthetic_reference_expression update_template_expression update_template_literal_type_node update_template_literal_type_span update_template_span update_throw_statement update_tuple_type_node update_type_of_expression update_void_expression"],
    ["","fn","NonNullExpression","clone_node for_each_child visit_each_child"],
    ["","fn","NoSubstitutionTemplateLiteral","clone_node"],
    ["","fn","NotEmittedStatement","clone_node"],
    ["","fn","NotEmittedTypeElement","clone_node"],
    ["","fn","NumericLiteral","clone_node"],
    ["","fn","ObjectLiteralExpression","clone_node for_each_child visit_each_child"],
    ["","fn","OmittedExpression","clone_node"],
    ["","fn","OptionalTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","ParameterDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ParenthesizedExpression","clone_node for_each_child visit_each_child"],
    ["","fn","ParenthesizedTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","PartiallyEmittedExpression","clone_node for_each_child visit_each_child"],
    ["","fn","PostfixUnaryExpression","clone_node for_each_child visit_each_child"],
    ["","fn","PrefixUnaryExpression","clone_node for_each_child visit_each_child"],
    ["","fn","PrivateIdentifier","clone_node"],
    ["","fn","PropertyAccessExpression","clone_node for_each_child visit_each_child"],
    ["","fn","PropertyAssignment","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","PropertyDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","PropertySignatureDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","QualifiedName","clone_node for_each_child visit_each_child"],
    ["","fn","RegularExpressionLiteral","clone_node"],
    ["","fn","RestTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","ReturnStatement","clone_node for_each_child visit_each_child"],
    ["","fn","SatisfiesExpression","clone_node for_each_child visit_each_child"],
    ["","fn","SemicolonClassElement","clone_node"],
    ["","fn","SetAccessorDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","ShorthandPropertyAssignment","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","SpreadAssignment","clone_node for_each_child visit_each_child"],
    ["","fn","SpreadElement","clone_node for_each_child visit_each_child"],
    ["","fn","StringLiteral","clone_node"],
    ["","fn","SwitchStatement","clone_node for_each_child visit_each_child"],
    ["","fn","SyntaxList","clone_node for_each_child visit_each_child"],
    ["","fn","SyntheticExpression","clone_node for_each_child type_ visit_each_child"],
    ["","fn","SyntheticReferenceExpression","clone_node for_each_child visit_each_child"],
    ["","fn","TaggedTemplateExpression","clone_node for_each_child visit_each_child"],
    ["","fn","TemplateExpression","clone_node for_each_child visit_each_child"],
    ["","fn","TemplateHead","clone_node"],
    ["","fn","TemplateLiteralTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","TemplateLiteralTypeSpan","clone_node for_each_child visit_each_child"],
    ["","fn","TemplateMiddle","clone_node"],
    ["","fn","TemplateSpan","clone_node for_each_child visit_each_child"],
    ["","fn","TemplateTail","clone_node"],
    ["","fn","ThisTypeNode","clone_node"],
    ["","fn","ThrowStatement","clone_node for_each_child visit_each_child"],
    ["","fn","Token","clone_node"],
    ["","fn","TryStatement","clone_node for_each_child visit_each_child"],
    ["","fn","TupleTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","TypeAliasDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","TypeAssertion","clone_node for_each_child visit_each_child"],
    ["","fn","TypeLiteralNode","clone_node for_each_child visit_each_child"],
    ["","fn","TypeOfExpression","clone_node for_each_child visit_each_child"],
    ["","fn","TypeOperatorNode","clone_node for_each_child visit_each_child"],
    ["","fn","TypeParameterDeclaration","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","TypePredicateNode","clone_node for_each_child visit_each_child"],
    ["","fn","TypeQueryNode","clone_node for_each_child visit_each_child"],
    ["","fn","TypeReferenceNode","clone_node for_each_child visit_each_child"],
    ["","fn","UnionTypeNode","clone_node for_each_child visit_each_child"],
    ["","fn","VariableDeclaration","clone_node for_each_child visit_each_child"],
    ["","fn","VariableDeclarationList","clone_node for_each_child visit_each_child"],
    ["","fn","VariableStatement","clone_node for_each_child set_modifiers visit_each_child"],
    ["","fn","VoidExpression","clone_node for_each_child visit_each_child"],
    ["","fn","WhileStatement","clone_node for_each_child visit_each_child"],
    ["","fn","WithStatement","clone_node for_each_child visit_each_child"],
    ["","fn","YieldExpression","clone_node for_each_child visit_each_child"],
    ["omit","fn","","is_additive_operator is_additive_operator_or_higher is_array_type_node is_assignment_operator_or_higher is_binary_operator is_bitwise_operator is_bitwise_operator_or_higher is_break_statement is_case_block is_compound_assignment_operator is_continue_statement is_debugger_statement is_delete_expression is_do_statement is_equality_operator is_equality_operator_or_higher is_exponentiation_operator is_import_attribute is_import_phase_modifier_kind is_jsdoc_all_type is_jsdoc_link is_jsdoc_link_code is_jsdoc_link_plain is_jsdoc_node_kind is_jsdoc_optional_type is_jsdoc_overload_tag is_jsdoc_override_tag is_jsdoc_private_tag is_jsdoc_property_tag is_jsdoc_protected_tag is_jsdoc_public_tag is_jsdoc_readonly_tag is_jsdoc_see_tag is_jsdoc_text is_jsdoc_this_tag is_jsdoc_throws_tag is_jsdoc_unknown_tag is_jsdoc_variadic_type is_jsx_closing_fragment is_jsx_token_kind is_keyword_expression is_keyword_expression_kind is_keyword_type_kind is_keyword_type_node is_logical_operator is_logical_operator_or_higher is_missing_declaration is_multiplicative_operator is_multiplicative_operator_or_higher is_not_emitted_type_element is_postfix_unary_operator is_prefix_unary_operator is_pseudo_literal_kind is_relational_operator is_relational_operator_or_higher is_semicolon_class_element is_shift_operator is_shift_operator_or_higher is_template_literal_type_node is_template_middle is_token is_trivia_kind is_type_assertion is_while_statement is_with_statement"],
    ["omit","fn","ArrowFunction","end_flow_node flow_node locals next_container set_end_flow_node set_flow_node set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","BigIntLiteral","set_token_flags"],
    ["omit","fn","BinaryExpression","set_right set_symbol set_type symbol"],
    ["omit","fn","BindingElement","flow_node local_symbol set_flow_node set_local_symbol set_symbol symbol"],
    ["omit","fn","Block","flow_node locals next_container set_flow_node set_locals set_next_container"],
    ["omit","fn","BodyBase","asterisk_token body set_end_flow_node"],
    ["omit","fn","BreakStatement","flow_node set_flow_node"],
    ["omit","fn","CallExpression","set_symbol symbol"],
    ["omit","fn","CallSignatureDeclaration","full_signature locals next_container set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","CaseBlock","locals next_container set_locals set_next_container"],
    ["omit","fn","CatchClause","locals next_container set_locals set_next_container"],
    ["omit","fn","ClassDeclaration","flow_node local_symbol locals next_container set_flow_node set_heritage_clauses set_local_symbol set_locals set_next_container set_symbol set_type_parameters symbol"],
    ["omit","fn","ClassExpression","local_symbol locals next_container set_heritage_clauses set_local_symbol set_locals set_next_container set_symbol set_type_parameters symbol"],
    ["omit","fn","ClassLikeBase","local_symbol locals next_container set_heritage_clauses set_local_symbol set_locals set_modifiers set_next_container set_type_parameters"],
    ["omit","fn","ClassStaticBlockDeclaration","locals next_container set_locals set_next_container set_symbol symbol"],
    ["omit","fn","ConditionalTypeNode","locals next_container set_locals set_next_container"],
    ["omit","fn","ConstructorDeclaration","asterisk_token end_flow_node locals next_container set_end_flow_node set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","ConstructorTypeNode","full_signature locals next_container set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","ConstructSignatureDeclaration","full_signature locals next_container set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","ContinueStatement","flow_node set_flow_node"],
    ["omit","fn","DebuggerStatement","flow_node set_flow_node"],
    ["omit","fn","DoStatement","flow_node set_flow_node"],
    ["omit","fn","ElementAccessExpression","flow_node set_flow_node"],
    ["omit","fn","EmptyStatement","flow_node set_flow_node"],
    ["omit","fn","EnumDeclaration","flow_node local_symbol set_flow_node set_local_symbol set_symbol symbol"],
    ["omit","fn","EnumMember","modifiers set_symbol symbol"],
    ["omit","fn","ExportableBase","local_symbol set_local_symbol"],
    ["omit","fn","ExportAssignment","flow_node set_expression set_flow_node set_symbol set_type symbol"],
    ["omit","fn","ExportDeclaration","flow_node set_flow_node set_symbol symbol"],
    ["omit","fn","ExportSpecifier","local_symbol set_local_symbol set_symbol symbol"],
    ["omit","fn","ExpressionStatement","flow_node set_flow_node"],
    ["omit","fn","ExpressionWithTypeArguments","set_type_arguments"],
    ["omit","fn","FlowNodeBase","flow_node set_flow_node"],
    ["omit","fn","ForInOrOfStatement","flow_node locals next_container set_flow_node set_locals set_next_container"],
    ["omit","fn","ForStatement","flow_node locals next_container set_flow_node set_locals set_next_container"],
    ["omit","fn","FunctionDeclaration","end_flow_node flow_node local_symbol locals next_container set_end_flow_node set_flow_node set_full_signature set_local_symbol set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","FunctionExpression","end_flow_node flow_node locals next_container set_end_flow_node set_flow_node set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","FunctionLikeBase","locals next_container set_full_signature set_locals set_next_container set_parameters set_type set_type_parameters"],
    ["omit","fn","FunctionTypeNode","full_signature locals modifiers next_container set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","GetAccessorDeclaration","asterisk_token end_flow_node flow_node locals next_container set_end_flow_node set_flow_node set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","IfStatement","flow_node set_flow_node"],
    ["omit","fn","ImportClause","local_symbol set_local_symbol set_phase_modifier set_symbol symbol"],
    ["omit","fn","ImportDeclaration","flow_node set_flow_node set_symbol symbol"],
    ["omit","fn","ImportEqualsDeclaration","flow_node local_symbol set_flow_node set_local_symbol set_symbol symbol"],
    ["omit","fn","ImportSpecifier","local_symbol set_local_symbol set_symbol symbol"],
    ["omit","fn","IndexSignatureDeclaration","full_signature locals next_container set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol type_parameters"],
    ["omit","fn","InterfaceDeclaration","flow_node local_symbol set_flow_node set_local_symbol set_symbol symbol"],
    ["omit","fn","IterationStatementBase","flow_node set_flow_node statement"],
    ["omit","fn","JSDocCommentBase","text"],
    ["omit","fn","JSDocSignature","set_symbol symbol"],
    ["omit","fn","JSDocTagBase","comment tag_name"],
    ["omit","fn","JSDocTypeLiteral","set_symbol symbol"],
    ["omit","fn","JsxAttribute","set_symbol symbol"],
    ["omit","fn","JsxAttributes","set_symbol symbol"],
    ["omit","fn","JsxSpreadAttribute","set_symbol symbol"],
    ["omit","fn","JsxText","set_token_flags token_flags"],
    ["omit","fn","KeywordExpression","flow_node set_flow_node"],
    ["omit","fn","LabeledStatement","flow_node set_flow_node"],
    ["omit","fn","LiteralLikeNodeBase","set_token_flags"],
    ["omit","fn","LocalsContainerBase","locals next_container set_next_container"],
    ["omit","fn","MappedTypeNode","locals next_container set_locals set_next_container set_symbol symbol"],
    ["omit","fn","MetaProperty","flow_node set_flow_node"],
    ["omit","fn","MethodDeclaration","end_flow_node flow_node locals next_container set_end_flow_node set_flow_node set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","MethodSignatureDeclaration","full_signature locals next_container set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","MissingDeclaration","flow_node set_flow_node set_symbol symbol"],
    ["omit","fn","ModifiersBase","modifiers set_modifiers"],
    ["omit","fn","ModuleBlock","flow_node set_flow_node"],
    ["omit","fn","ModuleDeclaration","asterisk_token end_flow_node flow_node local_symbol locals next_container set_end_flow_node set_flow_node set_local_symbol set_locals set_next_container set_symbol symbol"],
    ["omit","fn","NamedMemberBase","modifiers name postfix_token set_modifiers"],
    ["omit","fn","NamedTupleMember","set_symbol symbol"],
    ["omit","fn","NamespaceExport","set_symbol symbol"],
    ["omit","fn","NamespaceExportDeclaration","flow_node set_flow_node set_symbol symbol"],
    ["omit","fn","NamespaceImport","local_symbol set_local_symbol set_symbol symbol"],
    ["omit","fn","Node","as_debugger_statement as_empty_statement as_jsdoc_all_type as_jsx_closing_fragment as_jsx_opening_fragment as_not_emitted_statement as_not_emitted_type_element as_omitted_expression as_semicolon_class_element as_this_type_node"],
    ["omit","fn","NodeWithTypeArgumentsBase","type_arguments"],
    ["omit","fn","NoSubstitutionTemplateLiteral","raw_text set_symbol set_token_flags symbol token_flags"],
    ["omit","fn","NotEmittedStatement","flow_node set_flow_node"],
    ["omit","fn","NotEmittedTypeElement","set_symbol symbol"],
    ["omit","fn","NumericLiteral","set_token_flags"],
    ["omit","fn","ObjectLiteralExpression","set_symbol symbol"],
    ["omit","fn","ParameterDeclaration","set_question_token set_symbol set_type symbol"],
    ["omit","fn","ParenthesizedExpression","set_expression"],
    ["omit","fn","PropertyAccessExpression","flow_node set_flow_node"],
    ["omit","fn","PropertyAssignment","set_initializer set_symbol set_type symbol"],
    ["omit","fn","PropertyDeclaration","set_initializer set_symbol set_type symbol"],
    ["omit","fn","PropertySignatureDeclaration","set_symbol set_type symbol"],
    ["omit","fn","QualifiedName","flow_node set_flow_node"],
    ["omit","fn","RegularExpressionLiteral","set_token_flags"],
    ["omit","fn","ReturnStatement","flow_node set_expression set_flow_node"],
    ["omit","fn","SemicolonClassElement","set_symbol symbol"],
    ["omit","fn","SetAccessorDeclaration","asterisk_token end_flow_node flow_node locals next_container set_end_flow_node set_flow_node set_full_signature set_locals set_next_container set_parameters set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","ShorthandPropertyAssignment","set_object_assignment_initializer set_symbol set_type symbol"],
    ["omit","fn","SpreadAssignment","set_symbol symbol"],
    ["omit","fn","StringLiteral","set_token_flags"],
    ["omit","fn","SwitchStatement","flow_node set_flow_node"],
    ["omit","fn","TemplateHead","set_token_flags token_flags"],
    ["omit","fn","TemplateLiteralLikeNodeBase","raw_text set_token_flags template_flags text token_flags"],
    ["omit","fn","TemplateMiddle","set_token_flags token_flags"],
    ["omit","fn","TemplateTail","set_token_flags token_flags"],
    ["omit","fn","ThrowStatement","flow_node set_flow_node"],
    ["omit","fn","TryStatement","flow_node set_flow_node"],
    ["omit","fn","TypeAliasDeclaration","flow_node local_symbol locals next_container set_flow_node set_local_symbol set_locals set_next_container set_symbol set_type set_type_parameters symbol"],
    ["omit","fn","TypeLiteralNode","set_symbol symbol"],
    ["omit","fn","TypeParameterDeclaration","set_symbol symbol"],
    ["omit","fn","UnionOrIntersectionTypeNodeBase","types"],
    ["omit","fn","VariableDeclaration","local_symbol set_initializer set_local_symbol set_symbol set_type symbol"],
    ["omit","fn","VariableStatement","flow_node set_flow_node"],
    ["omit","fn","WhileStatement","flow_node set_flow_node"],
    ["omit","fn","WithStatement","flow_node set_flow_node"],
    ["pub(crate)","field","BreakStatement","label"],
    ["pub(crate)","field","ConditionalExpression","question_token"],
    ["pub(crate)","field","ContinueStatement","label"],
    ["pub(crate)","field","DeleteExpression","expression"],
    ["pub(crate)","field","ExportAssignment","expression type_"],
    ["pub(crate)","field","ExternalModuleReference","expression"],
    ["pub(crate)","field","FlowNodeBase","flow_node"],
    ["pub(crate)","field","JSDocAugmentsTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocCallbackTag","jsdoc_tag_base type_expression"],
    ["pub(crate)","field","JSDocDeprecatedTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocImplementsTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocImportTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocOverloadTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocOverrideTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocParameterOrPropertyTag","jsdoc_tag_base name"],
    ["pub(crate)","field","JSDocPrivateTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocProtectedTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocPublicTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocReadonlyTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocReturnTag","jsdoc_tag_base type_expression"],
    ["pub(crate)","field","JSDocSatisfiesTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocSeeTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocTagBase","comment tag_name"],
    ["pub(crate)","field","JSDocTemplateTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocThisTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocThrowsTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocTypedefTag","jsdoc_tag_base type_expression"],
    ["pub(crate)","field","JSDocTypeTag","jsdoc_tag_base"],
    ["pub(crate)","field","JSDocUnknownTag","jsdoc_tag_base"],
    ["pub(crate)","field","JsxAttributes","properties"],
    ["pub(crate)","field","JsxClosingElement","tag_name"],
    ["pub(crate)","field","JsxOpeningElement","type_arguments"],
    ["pub(crate)","field","JsxSelfClosingElement","type_arguments"],
    ["pub(crate)","field","NonNullExpression","expression"],
    ["pub(crate)","field","OptionalTypeNode","type_"],
    ["pub(crate)","field","PropertyAssignment","type_"],
    ["pub(crate)","field","PropertyDeclaration","initializer type_"],
    ["pub(crate)","field","RestTypeNode","type_"],
    ["pub(crate)","field","ReturnStatement","expression"],
    ["pub(crate)","field","ShorthandPropertyAssignment","type_"],
    ["pub(crate)","field","TaggedTemplateExpression","type_arguments"],
    ["pub(crate)","field","TemplateLiteralTypeSpan","type_"],
    ["pub(crate)","field","ThrowStatement","expression"],
    ["pub(crate)","field","TupleTypeNode","elements"],
    ["pub(crate)","field","VariableDeclaration","initializer type_"],
    ["pub(crate)","field","VoidExpression","expression"],
    ["pub(crate)","field","WithStatement","statement"],
    ["pub(crate)","fn","","is_as_expression is_jsdoc_deprecated_tag is_jsdoc_name_reference"],
    ["pub(crate)","fn","ClassLikeBase","modifiers name type_parameters"],
    ["pub(crate)","fn","ConstructorDeclaration","full_signature"],
    ["pub(crate)","fn","EnumMember","postfix_token"],
    ["pub(crate)","fn","GetAccessorDeclaration","postfix_token"],
    ["pub(crate)","fn","LiteralLikeNodeBase","token_flags"],
    ["pub(crate)","fn","Node","as_jsdoc_text"],
    ["pub(crate)","fn","NodeFactory","update_jsdoc_parameter_or_property_tag"],
    ["pub(crate)","fn","SetAccessorDeclaration","postfix_token"],
];

// ── naming ───────────────────────────────────────────────────────────────────

const RUST_KEYWORDS = new Set(["type", "in", "as", "ref", "mod", "match", "loop", "override", "static", "const", "struct", "enum", "impl", "fn", "let", "yield", "abstract", "final", "use", "where", "true", "false", "self", "super", "crate", "move", "return", "if", "else", "for", "while", "break", "continue", "pub", "trait", "unsafe", "extern", "dyn", "async", "await", "box", "do", "macro", "priv", "typeof", "unsized", "virtual", "try"]);

function snake(s: string): string {
    s = s.replace(/JSDoc/g, "Jsdoc");
    return s.replace(/([a-z0-9])([A-Z])/g, "$1_$2").replace(/([A-Z]+)([A-Z][a-z])/g, "$1_$2").toLowerCase();
}

function ident(s: string): string {
    const n = snake(s);
    return RUST_KEYWORDS.has(n) ? n + "_" : n;
}

function paramName(m: MemberInfo): string {
    return ident(m.goParamName());
}

// ── Cell policy: fields Go mutates after construction ─────────────────────────
// goOnly fields (symbol, locals, flow nodes, ...) are always Cells. The list below is exactly the set of
// fields the parser's reparser writes after construction (MutableNode.SetType/SetExpression/
// SetInitializer/SetModifiers call sites and direct writes in reparser.go). Mirrored in docs/AST.md.
// They are `OwnedCell`s: after binding, only nodes a checker created itself are written (docs/PORTING.md,
// "Threading").

const CELL_EXPLICIT = new Set([
    "ModifiersBase.modifiers",
    "FunctionLikeBase.TypeParameters",
    "FunctionLikeBase.Parameters",
    "FunctionLikeBase.Type",
    "FunctionLikeBase.FullSignature",
    "ClassLikeBase.TypeParameters",
    "ClassLikeBase.HeritageClauses",
    "VariableDeclaration.Type",
    "VariableDeclaration.Initializer",
    "ParameterDeclaration.Type",
    "ParameterDeclaration.QuestionToken",
    "PropertyDeclaration.Type",
    "PropertyDeclaration.Initializer",
    "PropertySignatureDeclaration.Type",
    "PropertyAssignment.Type",
    "PropertyAssignment.Initializer",
    "ShorthandPropertyAssignment.Type",
    "ShorthandPropertyAssignment.ObjectAssignmentInitializer",
    "ExportAssignment.Type",
    "ExportAssignment.Expression",
    "ReturnStatement.Expression",
    "ParenthesizedExpression.Expression",
    "BinaryExpression.Type",
    "BinaryExpression.Right",
    "TypeAliasDeclaration.TypeParameters",
    "TypeAliasDeclaration.Type",
    "ImportClause.PhaseModifier",
    "ExpressionWithTypeArguments.TypeArguments",
    "HeritageClause.Types",
    // Written by the checker's node builder (nodecopy.go: `c.AsStringLiteral().TokenFlags ^= ast.TokenFlagsSingleQuote` on a clone).
    "LiteralLikeNodeBase.TokenFlags",
]);

// Fields that exist in Go but carry no data in a type-check-only port.
const SKIPPED_FIELDS = new Set(["NodeBase.Flags", "CompositeBase.facts"]);

// ── layout model ──────────────────────────────────────────────────────────────

interface Field {
    owner: string; // struct or base that declares it
    name: string; // Go name
    rust: string; // Rust field name
    ty: string; // Rust value type (without Cell)
    cell: boolean;
    rare: boolean; // stored in the optional record (RARE_FIELDS)
    member: MemberInfo;
}

// The declaration symbol also stores an optional syntax record.
// No extra word is needed when all of these immutable fields are absent.
const RARE_FIELDS = new Map<string, string[]>([
    ["CallExpression", ["QuestionDotToken", "TypeArguments"]],
    ["VariableDeclaration", ["ExclamationToken"]],
    ["ImportDeclaration", ["Attributes"]],
    ["ImportSpecifier", ["PropertyName"]],
    ["ParameterDeclaration", ["DotDotDotToken", "Initializer"]],
    ["BindingElement", ["DotDotDotToken", "PropertyName", "Initializer"]],
]);

interface Layout {
    name: string;
    embeds: string[]; // kept base structs embedded as fields
    fields: Field[]; // own fields
}

function rustType(m: MemberInfo): string {
    if (m.goOnly) {
        switch (m.rawType) {
            case "*Symbol":
                return "Option<P<'db, Symbol<'db>>>";
            case "*FlowNode":
                return "Option<P<'db, FlowNode<'db>>>";
            case "SymbolTable":
                return "Option<P<'db, SymbolTable<'db>>>";
            case "*Node":
                return "Option<P<'db, Node<'db>>>";
        }
        throw new Error(`unknown goOnly type ${m.rawType} for ${m.name}`);
    }
    const t = m.type;
    if (t.kind === "list") {
        if (t.listKind === "raw") {
            if (t.elementType.baseKind() === "node") return "&'db [P<'db, Node<'db>>]";
            if (t.elementType.kind === "primitive" && t.elementType.name === "string") return "&'db [&'db str]";
            throw new Error(`unsupported raw list for ${m.name}`);
        }
        if (t.listKind === "ModifierList") return "Option<P<'db, ModifierList<'db>>>";
        return m.optional ? "Option<P<'db, NodeList<'db>>>" : "P<'db, NodeList<'db>>";
    }
    switch (t.baseKind()) {
        case "list":
            return m.optional ? "Option<P<'db, NodeList<'db>>>" : "P<'db, NodeList<'db>>";
        case "node":
            return m.optional ? "Option<P<'db, Node<'db>>>" : "P<'db, Node<'db>>";
        case "kind":
            return "Kind";
        case "primitive": {
            const name = (t as any).name;
            switch (name) {
                case "bool":
                    return "bool";
                case "string":
                    return "&'db str";
                case "int":
                    return "i32";
                case "TokenFlags":
                case "NodeFlags":
                case "ModifierFlags":
                    return name;
                case "any":
                    if (m.name === "Type") return "SyntheticTypeId";
                    throw new Error("unexpected untyped field " + m.name);
            }
            throw new Error(`unknown primitive ${name} for ${m.name}`);
        }
    }
    throw new Error(`unknown type for ${m.name}`);
}

function isCell(owner: string, m: MemberInfo): boolean {
    return m.goOnly || CELL_EXPLICIT.has(`${owner}.${m.name}`);
}

// Fields the Go parser was observed to leave nil although ast.json does not mark them optional
// (tools/oracle/nilfields run over the test corpus + lib files, parsed as .ts/.tsx/.js).
const OBSERVED_NIL = new Set<string>(JSON.parse(fs.readFileSync(path.join(import.meta.dirname, "nilable-fields.json"), "utf8")));
const widenedToOption: string[] = [];
// Constructed with nil by the reparser or checker (then assigned, or left nil on synthetic nodes).
const FORCE_OPTION = new Set(["FunctionLikeBase.Parameters", "TypeAliasDeclaration.Type"]);

function makeField(owner: string, m: MemberInfo): Field {
    let ty = rustType(m);
    if ((ty === "P<'db, Node<'db>>" || ty === "P<'db, NodeList<'db>>") && (OBSERVED_NIL.has(`${owner}.${m.name}`) || FORCE_OPTION.has(`${owner}.${m.name}`))) {
        ty = `Option<${ty}>`;
        widenedToOption.push(`${owner}.${m.name}`);
    }
    const rare = RARE_FIELDS.get(owner)?.includes(m.name) ?? false;
    const cell = isCell(owner, m);
    if (rare && (cell || !ty.startsWith("Option<"))) throw new Error(`rare field ${owner}.${m.name} must be a nil-able non-Cell field`);
    return { owner, name: m.name, rust: ident(m.name), ty, cell, rare, member: m };
}

function baseOwnFields(key: string): Field[] {
    const base = api.getBase(key)!;
    return base.fields.filter(f => !f.noGo && !SKIPPED_FIELDS.has(`${key}.${f.name}`)).map(f => makeField(key, f));
}

function isKeptBase(key: string): boolean {
    return baseOwnFields(key).length > 0;
}

// Bases without own Rust fields are transparent: their own bases are inlined into the embedding struct.
function expandEmbeds(keys: string[], seen: Set<string>, owner: string): string[] {
    const result: string[] = [];
    for (const key of keys) {
        if (seen.has(key)) continue;
        seen.add(key);
        if (isKeptBase(key)) {
            for (const d of allBasesBelow(key)) {
                if (seen.has(d) && isKeptBase(d)) throw new Error(`${owner}: base ${d} embedded twice`);
                seen.add(d);
            }
            result.push(key);
        }
        else {
            result.push(...expandEmbeds(api.getBase(key)!.extendsKeys, seen, owner));
        }
    }
    return result;
}

function allBasesBelow(key: string): string[] {
    const out: string[] = [];
    for (const k of api.getBase(key)!.extendsKeys) {
        out.push(k, ...allBasesBelow(k));
    }
    return out;
}

const baseLayouts = new Map<string, Layout>();
function baseLayout(key: string): Layout {
    let l = baseLayouts.get(key);
    if (!l) {
        l = { name: key, embeds: expandEmbeds(api.getBase(key)!.extendsKeys, new Set(), key), fields: baseOwnFields(key) };
        baseLayouts.set(key, l);
    }
    return l;
}

function nodeOwnMembers(node: NodeType): MemberInfo[] {
    return node.members.filter(m => !m.inherited && !m.isKindParam() && !m.noGo);
}

function nodeLayout(node: NodeType): Layout {
    return {
        name: node.name,
        embeds: expandEmbeds(node.extendsKeys, new Set(), node.name),
        fields: nodeOwnMembers(node).map(m => makeField(node.name, m)),
    };
}

interface FlatField extends Field {
    path: string; // e.g. "function_like_base.locals_container_base.locals"
    depth: number;
}

function flatten(l: Layout, prefix = "", depth = 0): FlatField[] {
    const out: FlatField[] = [];
    for (const f of l.fields) out.push({ ...f, path: prefix + f.rust, depth });
    for (const e of l.embeds) out.push(...flatten(baseLayout(e), `${prefix}${snake(e)}.`, depth + 1));
    return out;
}

// Promoted field set, Go-style: shallowest wins.
function promoted(l: Layout): FlatField[] {
    const all = flatten(l);
    const byName = new Map<string, FlatField>();
    for (const f of all) {
        const prev = byName.get(f.rust);
        if (!prev || f.depth < prev.depth) byName.set(f.rust, f);
    }
    return all.filter(f => byName.get(f.rust) === f);
}

// Path to an embedded base anywhere inside a layout.
function basePath(l: Layout, key: string, prefix = ""): string | undefined {
    for (const e of l.embeds) {
        const p = `${prefix}${snake(e)}`;
        if (e === key) return p;
        const inner = basePath(baseLayout(e), key, p + ".");
        if (inner) return inner;
    }
    return undefined;
}

function isEmptyLayout(l: Layout): boolean {
    return l.embeds.length === 0 && l.fields.length === 0;
}

// ── writer ────────────────────────────────────────────────────────────────────

const out: string[] = [];
function w(s = "") {
    out.push(s);
}

// Identifier keeps a shared source descriptor and a compact token length.
const HAND_WRITTEN_DATA = new Set(["Identifier"]);

// Optional accesses share the flow slot with their question-dot token.
function accessToken(f: Field): boolean {
    return f.name === "QuestionDotToken" &&
        (f.owner === "PropertyAccessExpression" || f.owner === "ElementAccessExpression");
}

function fieldDecl(f: Field): string {
    if (f.owner === "DeclarationBase" && f.name === "Symbol") return "DeclarationSymbol<'db>";
    if (f.owner === "NamedMemberBase" && f.rust === "name") return "MemberName<'db>";
    if (f.owner === "FlowNodeBase" && f.name === "FlowNode") return "FlowSlot<'db>";
    return f.cell ? `OwnedCell<${f.ty}>` : f.ty;
}

function defaultValue(ty: string): string {
    if (ty.startsWith("Option<")) return "None";
    if (ty === "Kind") return "Kind::Unknown";
    if (ty === "bool") return "false";
    if (ty === "&'db str") return '""';
    if (ty.startsWith("&'db [")) return "&[]";
    if (ty === "TokenFlags" || ty === "NodeFlags" || ty === "ModifierFlags") return `${ty}::None`;
    throw new Error(`no default for ${ty}`);
}

function flagConst(mask: string): string {
    const m = /^(TokenFlags|NodeFlags|ModifierFlags)(\w+)$/.exec(mask);
    if (!m) throw new Error(`bad mask ${mask}`);
    return `${m[1]}::${m[2]}`;
}

function isStringType(ty: string) {
    return ty === "&'db str" || ty === "&'db [&'db str]";
}

// ── generation ────────────────────────────────────────────────────────────────

const nodes = api.nodes();
const layouts = new Map<string, Layout>();
for (const n of nodes) layouts.set(n.name, nodeLayout(n));

function schemaMembers(node: NodeType): MemberInfo[] {
    return node.members.filter(m => !m.noFactory);
}

function isNodeFlagsMember(m: MemberInfo) {
    return m.type.kind === "primitive" && m.type.name === "NodeFlags";
}

function findFlat(l: Layout, name: string): FlatField {
    const f = promoted(l).find(f => f.name === name);
    if (!f) throw new Error(`${l.name}: no field ${name}`);
    return f;
}

function header() {
    w("// Code generated by tools/gen-ast/gen-ast.ts from ts-ref/tools/scripts/tsc/ast.json. DO NOT EDIT.");
    w("#![forbid(unsafe_code)]");
    w();
    w();
    w("use tsrs_core::{OwnedCell, P};");
    w();
    w("use crate::ast::*;");
    w("use crate::flow::*;");
    w("use crate::identifier::{Identifier, IdentifierRef};");
    w("use crate::kind::Kind;");
    w("use crate::nodeflags::NodeFlags;");
    w("use crate::symbol::{Symbol, SymbolTable};");
    w("use crate::tokenflags::TokenFlags;");
    w("use crate::visitor::{required_child, required_nilable_child, same_map_nodes, ChildVisitor};");
    w();
}

// These payloads build strings on demand and keep them in the file graph.
function needsStorage(l: Layout): boolean {
    return l.name === "JSDocCommentBase" || l.name === "JsxNamespacedName";
}

function genBaseStructs() {
    w("pub(crate) enum RareDeclaration<'db> {");
    for (const name of RARE_FIELDS.keys()) w(`    ${name}(${name}Rare<'db>),`);
    w("}");
    w();
    w("// ── Base structs ──────────────────────────────────────────────────────────");
    w();
    for (const b of api.bases()) {
        if (!isKeptBase(b.key)) continue;
        const l = baseLayout(b.key);
        w(`pub struct ${b.key}<'db> {`);        if (needsStorage(l)) w("    pub(crate) db: crate::Db<'db>,");
        for (const e of l.embeds) w(`    pub ${snake(e)}: ${e}<'db>,`);
        for (const f of l.fields) {
            if (f.owner === "NamedMemberBase" && f.rust === "postfix_token") continue;
            w(`    pub ${f.rust}: ${fieldDecl(f)},`);
        }
        w("}");
        w();
        genGetters(l);
    }
}

function genGetters(l: Layout) {
    const fields = promoted(l);
    if (fields.length === 0) return;
    w(`impl<'db> ${l.name}<'db> {`);
    for (const f of fields) {
        const fnName = f.rust;
        w(`    #[inline]`);
        w(`    pub fn ${fnName}(&self) -> ${f.ty} {`);
        if (accessToken(f)) w("        self.flow_node_base.flow_node.token()");
        else if (f.rare) {
            w(`        let RareDeclaration::${l.name}(extra) = self.declaration_base.symbol.syntax()? else { unreachable!() };`);
            w(`        extra.${f.rust}`);
        }
        else if (f.owner === "NamedMemberBase" && (f.rust === "name" || f.rust === "postfix_token")) {
            const base = basePath(l, "NamedMemberBase")!;
            w(`        self.${base}.name.${f.rust}()`);
        }
        else w(`        self.${f.path}${f.cell ? ".get()" : ""}`);
        w(`    }`);
        if (f.cell) {
            w(`    #[inline]`);
            w(`    pub fn set_${f.rust.replace(/_$/, "")}(&self, value: ${f.ty}) {`);
            w(`        self.${f.path}.set(value);`);
            w(`    }`);
        }
    }
    w("}");
    w();
}

function genStruct(node: NodeType) {
    if (node.name === "TypeReferenceNode") return; // one-word representation in ast.rs
    if (HAND_WRITTEN_DATA.has(node.name)) return;
    const l = layouts.get(node.name)!;
    if (isEmptyLayout(l)) {
        w("#[doc(hidden)]");
        w(`pub struct ${node.name};`);
        w();
        return;
    }
    const rare = l.fields.filter(f => f.rare);
    w(`pub struct ${node.name}<'db> {`);    if (needsStorage(l)) w("    pub(crate) db: crate::Db<'db>,");
    if (rare.length && !l.embeds.includes("DeclarationBase")) throw new Error("optional fields require a declaration");
    for (const e of l.embeds) w(`    pub ${snake(e)}: ${e}<'db>,`);
    for (const f of l.fields) if (!f.rare && !accessToken(f)) w(`    pub ${f.rust}: ${fieldDecl(f)},`);
    w("}");
    w();
    if (rare.length > 0) {
        w(`pub(crate) struct ${node.name}Rare<'db> {`);
        for (const f of rare) w(`    ${f.rust}: ${fieldDecl(f)},`);
        w("}");
        w();
    }
    genGetters(l);
}

// Builds the struct literal for a layout, pulling values from factory params by Go field name.
function structLiteral(l: Layout, values: Map<string, string>, indent: string, db = "self.db"): string {
    if (isEmptyLayout(l)) return l.name;
    if (l.name === "TypeReferenceNode") {
        return `TypeReferenceNode::new(${db}, ${values.get("TypeName")}, ${values.get("TypeArguments")})`;
    }
    const lines: string[] = [`${l.name} {`];
    if (needsStorage(l)) lines.push(`${indent}    db: ${db},`);
    for (const e of l.embeds) {
        if (e === "DeclarationBase" && RARE_FIELDS.has(l.name)) {
            const rare = rareLiteral(l, values, indent + "    ")!;
            lines.push(`${indent}    declaration_base: DeclarationBase { symbol: if ${rare.cond} { DeclarationSymbol::with_syntax(${db}, RareDeclaration::${l.name}(${rare.lit})) } else { DeclarationSymbol::default() } },`);
            continue;
        }
        if (e === "FlowNodeBase" && l.fields.some(accessToken)) {
            const token = values.get("QuestionDotToken") ?? "None";
            lines.push(`${indent}    flow_node_base: FlowNodeBase { flow_node: FlowSlot::access(${db}, ${token}) },`);
            continue;
        }
        lines.push(`${indent}    ${snake(e)}: ${structLiteral(baseLayout(e), values, indent + "    ", db)},`);
    }
    for (const f of l.fields) {
        if (f.rare || accessToken(f)) continue;
        if (l.name === "DeclarationBase" && f.name === "Symbol") {
            if (values.has(f.name)) throw new Error("unexpected symbol in constructor");
            lines.push(`${indent}    symbol: DeclarationSymbol::default(),`);
            continue;
        }
        if (l.name === "NamedMemberBase") {
            if (f.rust === "postfix_token") continue;
            if (f.rust === "name") {
                const name = values.get(f.name)!;
                const token = values.get("PostfixToken") ?? "None";
                lines.push(`${indent}    name: MemberName::new(${db}, ${name}, ${token}),`);
                continue;
            }
        }
        if (l.name === "FlowNodeBase" && f.name === "FlowNode") {
            if (values.has(f.name)) throw new Error("unexpected flow in constructor");
            lines.push(`${indent}    flow_node: FlowSlot::default(),`);
            continue;
        }
        const v = values.get(f.name) ?? defaultValue(f.ty);
        const value = f.cell ? `OwnedCell::new(${v})` : v;
        lines.push(value === f.rust ? `${indent}    ${f.rust},` : `${indent}    ${f.rust}: ${value},`);
    }
    lines.push(`${indent}}`);
    return lines.join("\n");
}

// The optional record literal of a node layout and the condition under which it is allocated.
function rareLiteral(l: Layout, values: Map<string, string>, indent: string): { cond: string; lit: string; } | undefined {
    const rare = l.fields.filter(f => f.rare);
    if (rare.length === 0) return undefined;
    const value = (f: Field) => values.get(f.name) ?? defaultValue(f.ty);
    const lines = [`${l.name}Rare {`, ...rare.map(f => value(f) === f.rust ? `${indent}    ${f.rust},` : `${indent}    ${f.rust}: ${value(f)},`), `${indent}}`];
    return { cond: rare.map(f => `${value(f)}.is_some()`).join(" || "), lit: lines.join("\n") };
}

// Factory parameter types are the storage field types (an inherited member may narrow the Go type, but
// the storage in the base is what Rust stores and returns).
function factoryParams(node: NodeType): { m: MemberInfo; name: string; ty: string; }[] {
    const l = layouts.get(node.name)!;
    return schemaMembers(node).map(m => {
        if (m.isKindParam()) return { m, name: "kind", ty: "Kind" };
        if (isNodeFlagsMember(m)) return { m, name: paramName(m), ty: "NodeFlags" };
        return { m, name: paramName(m), ty: findFlat(l, m.name).ty };
    });
}

function hasTextContent(node: NodeType): boolean {
    return schemaMembers(node).some(m => !m.isKindParam() && !m.goOnly && isStringType(rustType(m)));
}

// Later concrete node definitions override Token and other shared kind ranges.
// This is the same canonical kind mapping used by Go's generated casts and factories.
function canonicalKindsByNode(): Map<NodeType, string[]> {
    const nodeByKind = new Map<string, NodeType>();
    for (const node of nodes) {
        for (const kind of node.allKinds()) nodeByKind.set(kind.name, node);
    }
    const kindsByNode = new Map<NodeType, string[]>();
    for (const [kind, node] of nodeByKind) {
        const kinds = kindsByNode.get(node) ?? [];
        kinds.push(kind);
        kindsByNode.set(node, kinds);
    }
    return kindsByNode;
}

// NewToken must use the canonical payload for kinds also owned by a concrete node.
// The generated accessors dispatch through NodeDataTag, so a generic Token payload
// would make, for example, a NullKeyword lack KeywordExpression's flow data.
function genNewTokenFactory(token: NodeType) {
    const tokenKinds = new Set(token.allKinds().map(kind => kind.name));

    w("    pub fn new_token(&self, kind: Kind) -> P<'db, Node<'db>> {");
    w("        self.new_token_at(kind, tsrs_core::undefined_text_range(), NodeFlags::None)");
    w("    }");
    w();
    w("    fn new_token_at(&self, kind: Kind, loc: tsrs_core::TextRange, flags: NodeFlags) -> P<'db, Node<'db>> {");
    w('        assert!(is_token_kind(kind), "Invalid token kind");');
    w("        match kind {");
    for (const [node, canonicalKinds] of canonicalKindsByNode()) {
        const kinds = canonicalKinds.filter(kind => tokenKinds.has(kind));
        if (kinds.length === 0 || node === token) continue;
        const payload = node.name === "Identifier"
            ? "self.new_identifier_token(loc, flags)"
            : `self.new_node_at(kind, ${structLiteral(layouts.get(node.name)!, new Map(), "                ")}, 0, loc, flags).0`;
        w(`            ${kinds.map(kind => `Kind::${kind}`).join(" | ")} => ${payload},`);
    }
    w("            _ => self.new_node_at(kind, Token, 0, loc, flags).0,");
    w("        }");
    w("    }");
    w();
}

function genNewFactory(node: NodeType, parsed = false) {
    if (node.name === "Token") {
        genNewTokenFactory(node);
        return;
    }
    if (HAND_WRITTEN_DATA.has(node.name)) return;
    const l = layouts.get(node.name)!;
    const params = factoryParams(node);
    const kindMember = params.find(p => p.m.isKindParam());
    const flagsMembers = params.filter(p => isNodeFlagsMember(p.m));
    const factory = parsed ? "self.factory" : "self";
    const emit = (fnName: string, kindName: string) => {
        if (parsed) w("    #[inline]");
        w(`    pub fn ${fnName}(&self${params.map(p => `, ${p.name}: ${p.ty}`).join("")}) -> P<'db, Node<'db>> {`);
        if (kindMember) {
            const kinds = canonicalKindsByNode().get(node) ?? [];
            if (kinds.length === 0) throw new Error(`${node.name}: no canonical kinds`);
            w(`        assert!(matches!(kind, ${kinds.map(kind => `Kind::${kind}`).join(" | ")}), "Invalid node kind for ${node.name}");`);
        }
        if (node.name === "ArrowFunction") {
            w(`        let equals_greater_than_token = equals_greater_than_token.or_else(|| Some(${factory}.new_token(Kind::EqualsGreaterThanToken)));`);
        }
        const values = new Map<string, string>();
        for (const p of params) {
            if (p.m.isKindParam() || isNodeFlagsMember(p.m)) continue;
            values.set(p.m.name, p.m.bitmask ? `${p.name} & ${flagConst(p.m.bitmask)}` : p.name);
        }
        if (hasTextContent(node)) w(`        ${factory}.text_count.set(${factory}.text_count.get() + 1);`);
        const kindArg = kindMember ? "kind" : `Kind::${kindName}`;
        const data = structLiteral(l, values, "        ", `${factory}.db`);
        const newNode = `self.new_node(${kindArg}, ${data})`;
        if (parsed) {
            const flags = flagsMembers.map(f => f.m.bitmask ? `(${f.name} & ${flagConst(f.m.bitmask)})` : f.name);
            const all = ["self.flags", ...flags].join(" | ");
            const children = childMembers(node).length > 0;
            w(`        let (node, ${children ? "payload" : "_"}) = self.factory.new_node_at(${kindArg}, ${data}, 0, self.loc, ${all});`);
            if (children) w(`        payload.for_each_child(&mut |child| { child.set_parent(Some(node)); false });`);
            w("        node");
        }
        else if (flagsMembers.length > 0) {
            w(`        let node = ${newNode};`);
            for (const f of flagsMembers) {
                if (f.m.bitmask) w(`        node.flags.set(node.flags.get() | (${f.name} & ${flagConst(f.m.bitmask)}));`);
                else w(`        node.flags.set(${f.name});`);
            }
            w(`        node`);
        }
        else {
            w(`        ${newNode}`);
        }
        w(`    }`);
        w();
    };
    emit(`new_${snake(node.name)}`, node.syntaxKindName);
    for (const alias of node.kindAliases) emit(`new_${snake(alias)}`, alias);
}

function diffExpr(ty: string, a: string, b: string): string {
    if (ty.startsWith("&'db [")) return `!same_slice(${a}, ${b})`;
    return `${a} != ${b}`;
}

// Value of a factory member read back from existing data (`recv` = data struct, `nodeVar` = the Node).
function memberValue(l: Layout, m: MemberInfo, recv: string, nodeVar: string): string {
    if (m.isKindParam()) return `${nodeVar}.kind()`;
    if (isNodeFlagsMember(m)) return `${nodeVar}.flags.get()`;
    return `${recv}.${findFlat(l, m.name).rust}()`;
}

function genUpdateFactory(node: NodeType) {
    const l = layouts.get(node.name)!;
    const params = factoryParams(node);
    const updateParams = params.filter(p => !p.m.isKindParam());
    if (updateParams.length === 0) return;
    if (!updateParams.some(p => p.m.isChild())) return;
    w(`    pub fn update_${snake(node.name)}(&self, node: P<'db, Node<'db>>${updateParams.map(p => `, ${p.name}: ${p.ty}`).join("")}) -> P<'db, Node<'db>> {`);
    w(`        let data = node.as_${snake(node.name)}();`);
    const cmps = updateParams.map(p => diffExpr(p.ty, p.name, memberValue(l, p.m, "data", "node")));
    w(`        if ${cmps.join(" || ")} {`);
    const newArgs = params.map(p => p.m.isKindParam() ? "node.kind()" : p.name).join(", ");
    if (node.kindAliases.length > 0) {
        w(`            let updated = match node.kind() {`);
        w(`                Kind::${node.syntaxKindName} => self.new_${snake(node.name)}(${newArgs}),`);
        for (const a of node.kindAliases) w(`                Kind::${a} => self.new_${snake(a)}(${newArgs}),`);
        w(`                _ => panic!("unexpected kind in update_${snake(node.name)}: {:?}", node.kind()),`);
        w(`            };`);
        w(`            return update_node(updated, node, self);`);
    }
    else {
        w(`            return update_node(self.new_${snake(node.name)}(${newArgs}), node, self);`);
    }
    w(`        }`);
    w(`        node`);
    w(`    }`);
    w();
}

function childMembers(node: NodeType) {
    return schemaMembers(node).filter(m => m.isChild());
}

function hasForEachChild(node: NodeType) {
    if (node.handWritten) return true;
    return childMembers(node).length > 0;
}

function genForEachChild(node: NodeType) {
    const l = layouts.get(node.name)!;
    const children = childMembers(node);
    if (children.length === 0) return;
    w(`impl<'db> ${node.name}<'db> {`);
    w(`    pub fn for_each_child<V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(&self, v: &mut V) -> bool {`);
    if (node.handWrittenVisitor) {
        w(`        for_each_child_${snake(node.name)}(self, v)`);
    }
    else {
        const parts = children.map(m => {
            const f = findFlat(l, m.name);
            const access = `self.${f.rust}()`;
            const ty = f.ty;
            if (m.listKind === "raw") return `visit_nodes(v, ${access})`;
            if (m.listKind === "ModifierList") return `visit_modifiers(v, ${access})`;
            if (m.listKind === "NodeList" || m.type.baseKind() === "list") return ty.startsWith("Option") ? `visit_node_list(v, ${access})` : `visit_node_list(v, Some(${access}))`;
            return ty.startsWith("Option") ? `visit(v, ${access})` : `v(${access})`;
        });
        w(`        ${parts.join("\n            || ")}`);
    }
    w(`    }`);
    w(`}`);
    w();
}

function genVisitEachChild(node: NodeType) {
    const l = layouts.get(node.name)!;
    const members = schemaMembers(node);
    const children = members.filter(m => m.isChild());
    if (children.length === 0) return;
    w(`impl<'db> ${node.name}<'db> {`);
    w(`    pub fn visit_each_child(&self, node: P<'db, Node<'db>>, v: &mut impl ChildVisitor<'db>) -> P<'db, Node<'db>> {`);
    if (node.handWrittenVisitor) {
        w(`        visit_each_child_${snake(node.name)}(self, node, v)`);
        w(`    }`);
        w(`}`);
        w();
        return;
    }
    const updateMembers = members.filter(m => !m.isKindParam());
    const args: string[] = [];
    for (const m of updateMembers) {
        if (!m.isChild()) {
            args.push(memberValue(l, m, "self", "node"));
            continue;
        }
        const f = findFlat(l, m.name);
        const access = `self.${f.rust}()`;
        const opt = f.ty.startsWith("Option");
        if (m.type.kind === "list" && m.type.listKind === "raw") {
            w(`        let ${paramName(m)} = same_map_nodes(v.factory().db, ${access}, |n| required_child(v.visit_node_hooked(Some(n))));`);
            args.push(paramName(m));
            continue;
        }
        let call: string;
        if (m.visit) call = `v.visit_${snake(m.visit)}_hooked`;
        else if (m.listKind === "ModifierList") call = "v.visit_modifiers_hooked";
        else if (m.listKind === "NodeList" || m.type.baseKind() === "list") call = "v.visit_nodes_hooked";
        else call = "v.visit_node_hooked";
        if (m.visit === "modifiers") call = "v.visit_modifiers_hooked";
        const local = `${paramName(m)}_`;
        // Go wraps every required (non-optional) child in requiredChild.
        if (m.optional) {
            if (!opt) throw new Error(`optional child ${node.name}.${m.name} has non-optional Rust type ${f.ty}`);
            w(`        let ${local} = ${call}(${access});`);
        }
        else if (opt) w(`        let ${local} = required_nilable_child(${access}, ${call}(${access}));`);
        else w(`        let ${local} = required_child(${call}(Some(${access})));`);
        args.push(local);
    }
    w(`        v.factory().update_${snake(node.name)}(node, ${args.join(", ")})`);
    w(`    }`);
    w(`}`);
    w();
}

function genClone(node: NodeType) {
    if (HAND_WRITTEN_DATA.has(node.name)) return;
    const l = layouts.get(node.name)!;
    const params = factoryParams(node);
    const args = params.map(p => memberValue(l, p.m, "self", "node")).join(", ");
    const empty = isEmptyLayout(l);
    w(empty ? `impl ${node.name} {` : `impl<'db> ${node.name}<'db> {`);
    if (!args.includes("self.")) {
        w(`    #[expect(clippy::unused_self, reason = "Empty node data uses the same cloning interface as nodes with stored fields.")]`);
    }
    w(`    pub fn clone_node${empty ? "<'db>" : ""}(&self, node: P<'db, Node<'db>>, f: &NodeFactory<'db>) -> P<'db, Node<'db>> {`);
    if (node.kindAliases.length > 0) {
        w(`        let updated = match node.kind() {`);
        w(`            Kind::${node.syntaxKindName} => f.new_${snake(node.name)}(${args}),`);
        for (const a of node.kindAliases) w(`            Kind::${a} => f.new_${snake(a)}(${args}),`);
        w(`            _ => panic!("unexpected kind in ${node.name}.clone_node: {:?}", node.kind()),`);
        w(`        };`);
        w(`        clone_node(updated, node, f)`);
    }
    else {
        w(`        clone_node(f.new_${snake(node.name)}(${args}), node, f)`);
    }
    w(`    }`);
    w(`}`);
    w();
}

function genIsFunctions(node: NodeType) {
    const kindTypes = node.kindTypes();
    if (node.kindType.kind === "typeParameter") {
        w(`pub fn is_${snake(node.name)}<'db>(node: P<'db, Node<'db>>) -> bool {`);
        w(`    matches!(node.kind(), ${kindTypes.map(k => `Kind::${k.name}`).join(" | ")})`);
        w(`}`);
        w();
        return;
    }
    if (node.isMultiKind()) {
        for (const k of kindTypes) {
            w(`pub fn is_${snake(k.name)}<'db>(node: P<'db, Node<'db>>) -> bool {`);
            w(`    node.kind() == Kind::${k.name}`);
            w(`}`);
            w();
        }
        return;
    }
    w(`pub fn is_${snake(node.name)}<'db>(node: P<'db, Node<'db>>) -> bool {`);
    w(`    node.kind() == Kind::${node.syntaxKindName}`);
    w(`}`);
    w();
    for (const a of node.kindAliases) {
        w(`pub fn is_${snake(a)}<'db>(node: P<'db, Node<'db>>) -> bool {`);
        w(`    node.kind() == Kind::${a}`);
        w(`}`);
        w();
    }
}

// Hand-written node data (not in ast.json, or handWritten there) that still participates in NodeData.
const EXTRA_DATA = ["FlowSwitchClauseData", "FlowReduceLabelData"];

// Embed a single-word payload in the place a larger payload keeps its link.
// Entries here are layout choices, independent of the TypeScript schema.
const inlineData = new Set([
    "Identifier", "TypeReferenceNode", "KeywordExpression", "VariableDeclarationList", "NamedImports",
    "AwaitExpression", "UnionTypeNode", "LiteralTypeNode", "ArrayTypeNode",
    "ParenthesizedExpression", "BindingPattern", "Decorator", "NonNullExpression",
    "SpreadElement", "TypeOfExpression", "ComputedPropertyName", "TupleTypeNode",
    "ParenthesizedTypeNode", "IntersectionTypeNode", "NamedExports", "VoidExpression",
    "DeleteExpression", "InferTypeNode", "ExternalModuleReference", "JSDocNullableType",
    "RestTypeNode", "OptionalTypeNode", "JSDocTypeExpression", "JSDocNameReference",
    "JSDocOptionalType", "JSDocNonNullableType",
]);

function genNodeDataEnum() {
    w("// ── NodeData ──────────────────────────────────────────────────────────────");
    w();
    w("/// The node's data struct, as returned by `Node::data()` (the header holds the payload or a borrow of it).");
    w("#[derive(Clone, Copy)]");
    w("pub enum NodeData<'db, 'a> {");
    for (const n of nodes) {
        if (isEmptyLayout(layouts.get(n.name)!)) w(`    ${n.name},`);
        else if (n.name === "Identifier") w("    Identifier(IdentifierRef<'db, 'a>),");
        else w(`    ${n.name}(&'a ${n.name}<'db>),`);
    }
    for (const e of EXTRA_DATA) w(`    ${e}(&'a ${e}<'db>),`);
    w("}");
    w();
    w("/// Which payload a node contains (one variant per `NodeData` variant).");
    w("#[repr(u8)]");
    w("#[derive(Clone, Copy, PartialEq, Eq, Debug, zerocopy::IntoBytes, zerocopy::Immutable)]");
    w("pub enum NodeDataTag {");
    for (const n of nodes) w(`    ${n.name},`);
    for (const e of EXTRA_DATA) w(`    ${e},`);
    w("}");
    w();
    const tags = [...nodes.map(n => n.name), ...EXTRA_DATA];
    const sourceLiterals = ["StringLiteral", "NumericLiteral"];
    // Split the record types evenly to keep both writer paths and Rust's type depth short.
    const paths = new Map<string, number[]>();
    function blocks(names: string[], path: number[] = []): string {
        if (names.length === 1) {
            const name = names[0];
            paths.set(name, path);
            if (inlineData.has(name)) return "tsrs_core::arena::Records<Node<'db>>";
            const suffix = layouts.has(name) && isEmptyLayout(layouts.get(name)!) ? "" : "<'db>";
            return `tsrs_core::arena::Records<NodeAlloc<'db, ${name}${suffix}>>`;
        }
        const mid = Math.ceil(names.length / 2);
        return `(${blocks(names.slice(0, mid), [...path, 0])}, ${blocks(names.slice(mid), [...path, 1])})`;
    }
    w("#[doc(hidden)]");
    w("#[repr(u8)]");
    w("pub enum NodeLinks<'db> {");
    for (const name of tags) {
        const suffix = layouts.has(name) && isEmptyLayout(layouts.get(name)!) ? "" : "<'db>";
        const slot = sourceLiterals.includes(name)
            ? `tsrs_core::ptr::DeferredLink<'db, crate::IdentifierSourceData<'db>, ${name}<'db>>`
            : inlineData.has(name) ? `${name}${suffix}` : `&'db ${name}${suffix}`;
        w(`    ${name}(OwnedCell<u8>, Kind, std::sync::atomic::AtomicU32, ${slot}),`);
    }
    w("}");
    w("impl NodeLinks<'_> {");
    w("    #[inline]");
    w("    pub(crate) fn info(&self) -> (&OwnedCell<u8>, Kind, &std::sync::atomic::AtomicU32) {");
    w("        match self {");
    w(`            ${tags.map(name => `Self::${name}(markers, kind, id, _)`).join(" | ")} => (markers, *kind, id),`);
    w("        }");
    w("    }");
    w("    #[inline]");
    w("    pub(crate) fn variant(&self) -> NodeDataTag {");
    w("        match self {");
    for (const name of tags) {
        w(`            Self::${name}(..) => NodeDataTag::${name},`);
    }
    w("        }");
    w("    }");
    w("}");
    w(`#[doc(hidden)]
    pub type NodeBlocks<'db> = tsrs_core::shared_graph!(storage ${blocks(tags)});

    pub(crate) trait NodePayload<'db>: Sized + Send + Sync + 'db {
        fn project<'s>(node:&'s Node<'db>) -> Option<&'s Self>;
        fn allocate(self, db: crate::Db<'db>, local: &'db tsrs_core::arena::RecordArena, kind:Kind, markers:u8, fields: NodeFields) -> (P<'db, Node<'db>>, &'db Self);
    }
    macro_rules! inline_payload {
        ($name:ident<$lt:lifetime>, $($side:tt),+) => {
            impl<'db> NodePayload<'db> for $name<'db> {
                #[inline]
                fn project<'s>(node:&'s Node<'db>) -> Option<&'s Self> {
                    if let NodeLinks::$name(_, _, _, data) = node.slots() {Some(data)} else {None}
                }
                #[inline]
                fn allocate(self, db: crate::Db<'db>, local: &'db tsrs_core::arena::RecordArena, kind:Kind, markers:u8, fields: NodeFields) -> (P<'db, Node<'db>>, &'db Self) {
                    let _ = (db, local);
                    let node = Node::from_parts(fields, NodeLinks::$name(OwnedCell::new(markers), kind, Default::default(),self));
                    let handle = tsrs_core::shared_graph!(
                        crate::storage::nodes(db)$(.split().$side)+.alloc(node),
                        local.alloc_dropless(node)
                    );
                    (handle,handle.into_ref().payload())
                }
            }
        };
    }
    macro_rules! payload {
        (@get $node:ident, $data:ident) => { *$data };
        (@get $node:ident, $data:ident, $resolve:ident) => { $node.$resolve($data) };
        (@store $data:ident) => { $data };
        (@store $data:ident, $resolve:ident) => { tsrs_core::ptr::DeferredLink::resolved($data) };
        ($name:ident $(<$lt:lifetime>)?, $($side:tt),+ $(; $resolve:ident)?) => {
            impl<'db> NodePayload<'db> for $name $(<$lt>)? {
                #[inline]
                fn project<'s>(node:&'s Node<'db>) -> Option<&'s Self> {
                    match node.slots() {
                       NodeLinks::$name(_, _, _, data) => Some(payload!(@get node, data $(, $resolve)?)),
                       _=>None
                    }
                }
                #[inline]
                fn allocate(self, db: crate::Db<'db>, local: &'db tsrs_core::arena::RecordArena, kind:Kind, markers:u8, fields: NodeFields) -> (P<'db, Node<'db>>, &'db Self) {
                    let _ = (db, local);
                    let header=|data|Node::from_parts(fields, NodeLinks::$name(OwnedCell::new(markers),kind,Default::default(),payload!(@store data $(, $resolve)?)));
                    tsrs_core::shared_graph!(
                        NodeAlloc::<Self>::allocate(&crate::storage::nodes(db)$(.split().$side)+,self,header),
                        NodeAlloc::<Self>::allocate_local(local,self,header)
                    )
                }
            }
        };
    }`);
    for (const [name, path] of paths) {
        const suffix = layouts.has(name) && isEmptyLayout(layouts.get(name)!) ? "" : "<'db>";
        const method = inlineData.has(name) ? "inline_payload" : "payload";
        const source = sourceLiterals.includes(name) ? `; resolve_${snake(name)}` : "";
        w(`${method}!(${name}${suffix}, ${path.join(", ")}${source});`);
    }
    w();
}

// One match arm over `self.data_tag()`; `d.` in `expr` stands for the node's data struct.
function arm(name: string, expr: string, receiver = "self"): string {
    if (isEmptyLayout(layouts.get(name)!)) return `            NodeDataTag::${name} => ${expr},`;
    return `            NodeDataTag::${name} => ${expr.replace(/\bd\./g, `${receiver}.payload::<${name}<'db>>().`)},`;
}

function genNodeImpl() {
    w("// ── Node casts and generic dispatch ──────────────────────────────────────");
    w();
    w("impl<'db> Node<'db> {");
    w(`    /// The node's data struct.`);
    w(`    pub fn data(&self) -> NodeData<'db, '_> {`);
    w(`        match self.data_tag() {`);
    for (const n of nodes) {
        if (isEmptyLayout(layouts.get(n.name)!)) w(`            NodeDataTag::${n.name} => NodeData::${n.name},`);
        else if (n.name === "Identifier") w("            NodeDataTag::Identifier => NodeData::Identifier(self.as_identifier()),");
        else w(`            NodeDataTag::${n.name} => NodeData::${n.name}(self.payload()),`);
    }
    for (const e of EXTRA_DATA) w(`            NodeDataTag::${e} => NodeData::${e}(self.payload()),`);
    w(`        }`);
    w(`    }`);
    w();
    for (const n of nodes) {
        const fn = `as_${snake(n.name)}`;
        const empty = isEmptyLayout(layouts.get(n.name)!);
        w(`    #[inline]`);
        if (n.name === "Identifier") {
            w("    pub fn as_identifier(&self) -> IdentifierRef<'db, '_> {");
            w('        self.try_identifier().unwrap_or_else(|| panic!("as_identifier called on {:?}", self.kind()))');
            w("    }");
            continue;
        }
        w(`    pub fn ${fn}(&self) -> &${n.name}${empty ? "" : "<'db>"} {`);
        if (empty) {
            w(`        assert!(self.data_tag() == NodeDataTag::${n.name}, "${fn} called on {:?}", self.kind());`);
            w(`        &${n.name}`);
        } else {
            w(`        self.try_payload().unwrap_or_else(|| panic!("${fn} called on {:?}", self.kind()))`);
        }
        w(`    }`);
    }
    for (const e of EXTRA_DATA) {
        const fn = `as_${snake(e)}`;
        w(`    #[inline]`);
        w(`    pub fn ${fn}(&self) -> &${e}<'db> {`);
        w(`        self.try_payload().unwrap_or_else(|| panic!("${fn} called on {:?}", self.kind()))`);
        w(`    }`);
    }
    w();

    // for_each_child dispatch
    w(`    pub fn for_each_child(&self, v: &mut dyn FnMut(P<'db, Node<'db>>) -> bool) -> bool {`);
    w(`        self.for_each_child_static(v)`);
    w(`    }`);
    w();
    w(`    /// \`for_each_child\` compiled for one visitor type: with a closure, no dynamic call per child (the parser`);
    w(`    /// visits the children of every node it finishes).`);
    w(`    pub fn for_each_child_static<V: FnMut(P<'db, Node<'db>>) -> bool + ?Sized>(&self, v: &mut V) -> bool {`);
    w(`        match self.data_tag() {`);
    for (const n of nodes) {
        if (!hasForEachChild(n)) continue;
        w(arm(n.name, `d.for_each_child(v)`));
    }
    w(`            _ => false,`);
    w(`        }`);
    w(`    }`);
    w();

    // visit_each_child dispatch
    w(`    pub(crate) fn visit_node_children(node: P<'db, Node<'db>>, v: &mut impl ChildVisitor<'db>) -> P<'db, Node<'db>> {`);
    w(`        match node.data_tag() {`);
    for (const n of nodes) {
        if (!hasForEachChild(n)) continue;
        w(arm(n.name, `d.visit_each_child(node, v)`, "node"));
    }
    w(`            _ => node,`);
    w(`        }`);
    w(`    }`);
    w();

    // clone_node dispatch
    w(`    pub(crate) fn clone_from_handle(node: P<'db, Node<'db>>, f: &NodeFactory<'db>) -> P<'db, Node<'db>> {`);
    w(`        match node.data_tag() {`);
    for (const n of nodes) {
        if (isEmptyLayout(layouts.get(n.name)!)) w(arm(n.name, `${n.name}.clone_node(node, f)`));
        else w(arm(n.name, `d.clone_node(node, f)`, "node"));
    }
    w(`            _ => panic!("clone_node: unsupported node data for {:?}", node.kind()),`);
    w(`        }`);
    w(`    }`);
    w();

    // Name() / Modifiers()
    const withField = (fieldName: string) =>
        nodes.filter(n => n.name !== "SourceFile" && promoted(layouts.get(n.name)!).some(f => f.name === fieldName));
    w(`    pub(crate) fn set_modifiers_data(&self, modifiers: Option<P<'db, ModifierList<'db>>>) {`);
    w(`        match self.data_tag() {`);
    for (const n of withField("modifiers")) w(arm(n.name, `{ d.set_modifiers(modifiers); }`));
    w(`            _ => {}`);
    w(`        }`);
    w(`    }`);
    w();

    w("}");
    w();
    w(`mod projection {
    use super::*;

    macro_rules! project {
        ($node:expr, $( $payload:ident => $($path:ident).+ ),+ $(,)?) => {
            match $node.data_tag() {
                $(NodeDataTag::$payload => Some(&$node.payload::<$payload>().$($path).+),)+
                _ => None,
            }
        };
    }

    impl<'db> Node<'db> {`);
    w();
    function fieldTable(entries: [string, string][], suffix: string) {
        w(`            project!(self,`);
        for (const [name, path] of entries) w(`                ${name} => ${path},`);
        w(`            )${suffix}`);
    }
    const names = withField("name").map(n => {
        const f = findFlat(layouts.get(n.name)!, "name");
        if (f.cell || f.rare || !["P<'db, Node<'db>>", "Option<P<'db, Node<'db>>>"].includes(f.ty)) {
            throw new Error(`expected an immutable inline name: ${n.name}`);
        }
        return { name: n.name, path: f.path, optional: f.ty.startsWith("Option") };
    });
    w(`        #[inline]`);
    w(`        pub fn name(&self) -> Option<P<'db, Node<'db>>> {`);
    const member = "named_member_base.name";
    fieldTable(names.filter(n => !n.optional && n.path !== member).map(n => [n.name, n.path]), ".copied().or_else(|| {");
    fieldTable(names.filter(n => n.path === member).map(n => [n.name, n.path]), ".map(MemberName::name).or_else(|| {");
    fieldTable(names.filter(n => n.optional).map(n => [n.name, n.path]), ".copied().flatten()");
    w(`            })})`);
    w(`        }`);
    w();
    w(`        #[inline]`);
    w(`        pub fn modifiers(&self) -> Option<P<'db, ModifierList<'db>>> {`);
    fieldTable(withField("modifiers").map(n => {
        const f = findFlat(layouts.get(n.name)!, "modifiers");
        if (!f.cell || f.rare || f.ty !== "Option<P<'db, ModifierList<'db>>>") throw new Error(`unexpected modifiers field: ${n.name}`);
        return [n.name, f.path];
    }), "?.get()");
    w(`        }`);
    w();
    // The flow node of every kind is read and written through `Node::flow_node()` / `set_flow_node()`
    // (identifiers keep theirs packed, without a `FlowNodeBase`), so this one is crate-private.
    const baseAccessors: [string, string][] = [
        ["case_or_default_clause_data", "CaseOrDefaultClauseBase"],
        ["flow_node_base", "FlowNodeBase"],
        ["declaration_data", "DeclarationBase"],
        ["exportable_data", "ExportableBase"],
        ["locals_container_data", "LocalsContainerBase"],
        ["function_like_data", "FunctionLikeBase"],
        ["class_like_data", "ClassLikeBase"],
        ["body_data", "BodyBase"],
        ["literal_like_data", "LiteralLikeNodeBase"],
        ["template_literal_like_data", "TemplateLiteralLikeNodeBase"],
    ];
    for (const [fn, base] of baseAccessors) {
        w(`        #[inline]`);
        w(`        ${fn === "flow_node_base" ? "pub(crate)" : "pub"} fn ${fn}(&self) -> Option<&${base}<'db>> {`);
        const entries: [string, string][] = [];
        for (const n of nodes) {
            if (HAND_WRITTEN_DATA.has(n.name)) continue;
            const p = basePath(layouts.get(n.name)!, base);
            if (p) entries.push([n.name, p]);
        }
        fieldTable(entries, "");
        w(`        }`);
        w();
    }
    w("    }");
    w("}");
    w();
}

function genFactory() {
    w("// ── NodeFactory constructors ─────────────────────────────────────────────");
    w();
    w("impl<'db> NodeFactory<'db> {");
    for (const n of nodes) {
        if (n.handWritten) continue;
        genNewFactory(n);
        genUpdateFactory(n);
    }
    w("}");
    w();
    // Hot parser paths have all their children, context flags and range
    // before allocation. Keep the general factory available for visitors.
    const parsed = new Set([
        "array_literal_expression",
        "array_type_node",
        "big_int_literal",
        "binary_expression",
        "block",
        "call_expression",
        "expression_statement",
        "expression_with_type_arguments",
        "if_statement",
        "import_clause",
        "import_declaration",
        "import_specifier",
        "keyword_expression",
        "keyword_type_node",
        "literal_type_node",
        "named_imports",
        "no_substitution_template_literal",
        "numeric_literal",
        "object_literal_expression",
        "parameter_declaration",
        "parenthesized_expression",
        "property_access_expression",
        "property_assignment",
        "qualified_name",
        "regular_expression_literal",
        "return_statement",
        "shorthand_property_assignment",
        "string_literal",
        "type_parameter_declaration",
        "type_reference_node",
        "variable_declaration",
        "variable_declaration_list",
        "variable_statement",
    ]);
    w("impl<'db> ParsedNodeFactory<'_, 'db> {");
    w("    pub fn new_token(&self, kind: Kind) -> P<'db, Node<'db>> {");
    w("        self.factory.new_token_at(kind, self.loc, self.flags)");
    w("    }");
    w();
    for (const n of nodes) {
        if (parsed.has(snake(n.name))) genNewFactory(n, true);
    }
    w("}");
    w();
}

function genKindAliasGuards() {
    w("// ── Kind alias guards ────────────────────────────────────────────────────");
    w();
    const skip = new Set(["isJSDocKind"]);
    for (const g of api.kindGuards()) {
        const tsName = kindGuardName(g.aliasName);
        if (skip.has(tsName)) continue;
        const fn = snake(tsName);
        w(`pub fn ${fn}(kind: Kind) -> bool {`);
        if (g.type === "range") {
            w(`    kind >= Kind::${screamingSnakeCase(g.first)} && kind <= Kind::${screamingSnakeCase(g.last)}`);
        }
        else {
            const expanded = api.expandKindAliasMembers(g.aliasName);
            w(`    matches!(kind, ${expanded.map(k => `Kind::${k.name}`).join(" | ")})`);
        }
        w(`}`);
        w();
    }
}

header();
genBaseStructs();
w("// ── Node data structs ─────────────────────────────────────────────────────");
w();
for (const n of nodes) {
    if (n.handWritten) continue;
    genStruct(n);
}
genNodeDataEnum();
genNodeImpl();
genFactory();
for (const n of nodes) {
    if (n.handWritten) continue;
    genForEachChild(n);
    genVisitEachChild(n);
    genClone(n);
}
w("// ── is_* predicates ──────────────────────────────────────────────────────");
w();
for (const n of nodes) genIsFunctions(n);
genKindAliasGuards();

fs.writeFileSync(outPath, rustSurface(out.join("\n"), SURFACE));
console.log(`Widened to Option (observed nil): ${[...new Set(widenedToOption)].sort().join(", ")}`);
console.log(`Wrote ${outPath}`);
