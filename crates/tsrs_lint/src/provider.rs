use crate::payload::ConfiguredRule;
use crate::rule::Rule;

/// Supplies additional native lint rules alongside the built-in `typescript-eslint` set.
///
/// Provider rule names must be qualified (`plugin/rule` or `@scope/plugin/rule`); unqualified names
/// are always resolved from the built-in registry.
pub trait RuleProvider: Send + Sync {
    /// Qualified rule names (`plugin/rule`) implemented by this provider.
    fn list_rules(&self) -> &[&'static str];

    fn has_rule(&self, name: &str) -> bool {
        self.list_rules().contains(&name)
    }

    /// Instantiates a rule for a file.
    ///
    /// Unlike built-in rules (which receive oxlint's `to_configuration()` object), external rules
    /// receive the raw JSON options array from the configuration (or `Value::Null` when none were
    /// configured).
    fn create_rule(&self, config: &ConfiguredRule) -> Result<Box<dyn Rule>, String>;
}

/// Default provider with no extra rules.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoExtraRules;

impl RuleProvider for NoExtraRules {
    fn list_rules(&self) -> &[&'static str] {
        &[]
    }

    fn create_rule(&self, config: &ConfiguredRule) -> Result<Box<dyn Rule>, String> {
        Err(format!("unknown rule: {}", config.name))
    }
}
