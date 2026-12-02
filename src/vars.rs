//! Variable resolvers.
//!
//! This module contains basic support for variable resolvers and an implementation of the same to resolve environment variables.

use std::borrow::Cow;
#[cfg(any(feature = "notify", test))]
use std::collections::HashMap;
use std::env;
use std::fmt;
use std::rc::Rc;

/// The error type for operations interacting with variables.
#[cfg_attr(test, derive(PartialEq))]
#[derive(Debug, thiserror::Error)]
pub(crate) enum VarError {
    /// Variable expansion exceeded the depth or replacement size limit.
    #[error("variable expansion exceeded its limit")]
    ExpansionLimit,

    /// The specified variable is not present.
    #[error("variable '{0}' not found")]
    NotPresent(
        /// Variable name for which no replacement was found.
        String,
    ),
}

/// Trait for variable resolvers.
pub(crate) trait VarResolver: fmt::Debug {
    /// Resolves the variable with the given name.
    fn resolve_var(&self, var_name: &str) -> Result<String, VarError>;
}

/// [`VarResolver`] implementation that simply returns the variable as-is.
#[derive(Debug)]
pub(crate) struct AsIsVarResolver;

impl VarResolver for AsIsVarResolver {
    /// Resolves a variable name through this resolver.
    fn resolve_var(&self, v: &str) -> Result<String, VarError> {
        Ok(format!("${{{v}}}"))
    }
}

/// [`VarResolver`] implementation that combines other variable resolvers.
#[derive(Debug)]
pub(crate) struct CombinedVarResolver {
    /// Variable resolvers consulted in priority order.
    resolvers: Vec<Rc<dyn VarResolver>>,
}

impl CombinedVarResolver {
    /// Constructs a new `CombinedVarResolver` with the given variable resolvers.
    pub(crate) fn new<I>(resolvers: I) -> Self
    where
        I: IntoIterator<Item = Rc<dyn VarResolver>>,
    {
        Self {
            resolvers: Vec::from_iter(resolvers),
        }
    }
}

impl VarResolver for CombinedVarResolver {
    /// Resolves a variable name through this resolver.
    #[tracing::instrument(level = "trace", ret)]
    fn resolve_var(&self, v: &str) -> Result<String, VarError> {
        for resolver in &self.resolvers {
            if let Ok(value) = resolver.resolve_var(v) {
                return Ok(value);
            }
        }

        Err(VarError::NotPresent(v.to_owned()))
    }
}

/// [`VarResolver`] implementation for environment variables from the operationg system.
#[derive(Debug)]
pub(crate) struct OsEnvVarResolver;

impl VarResolver for OsEnvVarResolver {
    /// Resolves a variable name through this resolver.
    #[tracing::instrument(level = "trace", ret)]
    fn resolve_var(&self, v: &str) -> Result<String, VarError> {
        if let Ok(val) = env::var(v) {
            return Ok(val);
        }

        Err(VarError::NotPresent(v.to_owned()))
    }
}

/// [`VarResolver`] that first removes the given prefix from the variable and then delegates to the given resolver.
#[derive(Debug)]
pub(crate) struct PrefixedVarResolver {
    /// Namespace removed before delegating variable lookup.
    prefix: String,

    /// Resolver responsible for delegated variable lookup.
    resolver: Rc<dyn VarResolver>,
}

impl PrefixedVarResolver {
    /// Constructs a new `PrefixedVarResolver` for the given variable resolver.
    pub(crate) fn new(prefix: impl Into<String>, resolver: Rc<dyn VarResolver>) -> Self {
        Self {
            prefix: prefix.into(),
            resolver,
        }
    }
}

impl VarResolver for PrefixedVarResolver {
    /// Resolves a variable name through this resolver.
    #[tracing::instrument(level = "trace", ret)]
    fn resolve_var(&self, v: &str) -> Result<String, VarError> {
        if let Some(v) = v.strip_prefix(&self.prefix) {
            return self.resolver.resolve_var(v);
        }

        Err(VarError::NotPresent(v.to_owned()))
    }
}

/// [`VarResolver`] implementation for Rust environment constants.
#[derive(Debug)]
pub(crate) struct RustEnvVarResolver;

impl VarResolver for RustEnvVarResolver {
    /// Resolves a variable name through this resolver.
    #[tracing::instrument(level = "trace", ret)]
    fn resolve_var(&self, v: &str) -> Result<String, VarError> {
        match v {
            "JU_ARCH" => Ok(env::consts::ARCH.to_string()),
            "JU_FAMILY" => Ok(env::consts::FAMILY.to_string()),
            "JU_OS" => Ok(env::consts::OS.to_string()),
            _ => Err(VarError::NotPresent(v.to_owned())),
        }
    }
}

/// [`VarResolver`] implementation for simple variables.
#[cfg(any(feature = "notify", test))]
#[derive(Debug)]
pub(crate) struct SimpleVarResolver<'a> {
    /// Registered variable names and their replacement values.
    vars: HashMap<Cow<'a, str>, String>,
}

#[cfg(any(feature = "notify", test))]
impl<'a> SimpleVarResolver<'a> {
    /// Constructs a new `SimpleVarResolver`.
    pub(crate) fn new() -> Self {
        Self { vars: HashMap::new() }
    }

    /// Registers the value for the given variable name.
    pub(crate) fn insert<K, V>(&mut self, name: K, val: V)
    where
        K: Into<Cow<'a, str>>,
        V: Into<String>,
    {
        self.vars.insert(name.into(), val.into());
    }
}

#[cfg(any(feature = "notify", test))]
impl VarResolver for SimpleVarResolver<'_> {
    /// Resolves a variable name through this resolver.
    #[tracing::instrument(level = "trace", ret)]
    fn resolve_var(&self, v: &str) -> Result<String, VarError> {
        match self.vars.get(v) {
            Some(value) => Ok(value.clone()),
            _ => Err(VarError::NotPresent(v.to_owned())),
        }
    }
}

/// Expands variables in strings with the help of variable resolvers.
#[derive(Debug)]
pub(crate) struct VarExpander {
    /// Resolver responsible for delegated variable lookup.
    #[doc(hidden)]
    resolver: CombinedVarResolver,
}

impl VarExpander {
    /// Constructs a new `VarExpander` with the given variable resolvers.
    pub(crate) fn new<I>(resolvers: I) -> Self
    where
        I: IntoIterator<Item = Rc<dyn VarResolver>>,
    {
        Self {
            resolver: CombinedVarResolver::new(resolvers),
        }
    }

    /// Expands all known variables in the given string.
    #[tracing::instrument(level = "trace", ret)]
    pub(crate) fn expand<'a, S>(&self, s: &'a S) -> Result<Cow<'a, str>, VarError>
    where
        S: ?Sized + AsRef<str> + fmt::Debug,
    {
        let mut current = Cow::Borrowed(s.as_ref());
        let mut remaining = 1_usize << 20;
        // Nested variables can contain cycles or grow on each substitution.
        for _ in 0..32 {
            let expanded = shellexpand::env_with_context(&current, |name| {
                let value = self.resolver.resolve_var(name)?;
                remaining = remaining.checked_sub(value.len()).ok_or(VarError::ExpansionLimit)?;

                Ok(Some(value))
            })
            .map_err(|error| error.cause)?;
            if expanded == current {
                return Ok(current);
            }
            current = Cow::Owned(expanded.into_owned());
        }

        Err(VarError::ExpansionLimit)
    }
}

#[allow(clippy::similar_names)]
#[cfg(test)]
mod tests {

    use super::*;
    use std::borrow::Cow;
    use std::env;
    use std::rc::Rc;
    use test_log::test;

    /// Preserves an unresolved variable as a placeholder.
    #[test]
    fn as_is_var_resolver() {
        let resolver = AsIsVarResolver;
        let resolved = resolver.resolve_var("abc.def").unwrap();
        assert_eq!(resolved, "${abc.def}");
    }

    /// Resolves an existing operating-system environment variable.
    #[test]
    fn env_var_resolver_known_var() {
        unsafe { env::set_var("MY_SHELL_VAR1", "MY_SHELL_VAL") };
        let resolver = OsEnvVarResolver;
        let resolved = resolver.resolve_var("MY_SHELL_VAR1").unwrap();
        assert_eq!(resolved, "MY_SHELL_VAL");
    }

    /// Reports the name of a missing environment variable.
    #[test]
    fn env_var_resolver_unknown_var() {
        unsafe { env::remove_var("MY_SHELL_VAR2") };
        let resolver = OsEnvVarResolver;
        let resolved = resolver.resolve_var("env.MY_SHELL_VAR2");
        let failed = match resolved {
            Ok(_) => false,
            Err(err) => matches!(err, VarError::NotPresent(name) if name == "env.MY_SHELL_VAR2"),
        };
        assert!(failed);
    }

    /// Resolves the runtime CPU architecture.
    #[test]
    fn rust_env_var_resolver_arch() {
        let resolver = RustEnvVarResolver;
        let resolved = resolver.resolve_var("JU_ARCH").unwrap();
        assert_eq!(resolved, env::consts::ARCH);
    }

    /// Resolves the runtime operating-system family.
    #[test]
    fn rust_env_var_resolver_family() {
        let resolver = RustEnvVarResolver;
        let resolved = resolver.resolve_var("JU_FAMILY").unwrap();
        assert_eq!(resolved, env::consts::FAMILY);
    }

    /// Resolves the runtime operating system.
    #[test]
    fn rust_env_var_resolver_os() {
        let resolver = RustEnvVarResolver;
        let resolved = resolver.resolve_var("JU_OS").unwrap();
        assert_eq!(resolved, env::consts::OS);
    }

    /// Resolves a registered variable with a borrowed name.
    #[test]
    fn simple_var_resolver_known_var() {
        let mut resolver = SimpleVarResolver::new();
        resolver.insert("foo.bar", "baz");
        let resolved = resolver.resolve_var("foo.bar").unwrap();
        assert_eq!(resolved, "baz");
    }

    /// Resolves a registered variable with an owned name.
    #[test]
    fn simple_var_resolver_owned_key() {
        let mut resolver = SimpleVarResolver::new();
        resolver.insert(format!("{}.{}", "foo", "bar"), "baz");
        let resolved = resolver.resolve_var("foo.bar").unwrap();
        assert_eq!(resolved, "baz");
    }

    /// Reports the name of an unregistered variable.
    #[test]
    fn simple_var_resolver_unknown_var() {
        let mut resolver = SimpleVarResolver::new();
        resolver.insert("foo.bar", "baz");
        let resolved = resolver.resolve_var("foo.buz");
        let failed = match resolved {
            Ok(_) => false,
            Err(err) => matches!(err, VarError::NotPresent(name) if name == "foo.buz"),
        };
        assert!(failed);
    }

    /// Builds variable resolvers used by the expansion tests.
    #[expect(clippy::similar_names)]
    fn var_expander() -> VarExpander {
        let mut foo_resolver = SimpleVarResolver::new();
        foo_resolver.insert("foo", "bar");
        let mut baz_resolver = SimpleVarResolver::new();
        baz_resolver.insert("baz", "${foo}");
        let mut buz_resolver = SimpleVarResolver::new();
        buz_resolver.insert("buz", "${buz}");
        let env_var_resolver = PrefixedVarResolver::new("env.", Rc::new(OsEnvVarResolver));
        let var_resolvers: [Rc<dyn VarResolver>; 4] = [Rc::new(foo_resolver), Rc::new(baz_resolver), Rc::new(buz_resolver), Rc::new(env_var_resolver)];

        VarExpander::new(var_resolvers)
    }

    /// Expands a namespaced environment variable in a placeholder.
    #[test]
    fn var_expander_known_env_var() {
        unsafe { env::set_var("MY_SHELL_VAR3", "MY_SHELL_VAL") };
        let expanded = var_expander().expand("${env.MY_SHELL_VAR3}").unwrap();
        assert_eq!(expanded, Cow::Borrowed("MY_SHELL_VAL"));
    }

    /// Propagates missing environment variables during expansion.
    #[test]
    fn var_expander_unknown_env_var() {
        unsafe { env::remove_var("MY_SHELL_VAR4") };
        let expanded = var_expander().expand("${env.MY_SHELL_VAR4}");
        let failed = match expanded {
            Ok(_) => false,
            Err(err) => matches!(err, VarError::NotPresent(name) if name == "env.MY_SHELL_VAR4"),
        };
        assert!(failed);
    }

    /// Replaces a placeholder with its registered value.
    #[test]
    fn var_expander_known_simple_var() {
        let expanded = var_expander().expand("${foo}").unwrap();
        assert_eq!(expanded, Cow::Borrowed("bar"));
    }

    /// Stops expansion when a variable resolves to its own placeholder.
    #[test]
    fn var_expander_known_simple_var_buz() {
        let expanded = var_expander().expand("${buz}").unwrap();
        assert_eq!(expanded, Cow::Borrowed("${buz}"));
    }

    /// Recursively expands placeholders in replacement values.
    #[test]
    fn var_expander_known_simple_var_nested() {
        let expanded = var_expander().expand("${baz}").unwrap();
        assert_eq!(expanded, Cow::Borrowed("bar"));
    }

    /// Reports cycles between successive placeholder expansions.
    #[test]
    fn var_expander_rejects_cycles() {
        let mut resolver = SimpleVarResolver::new();
        resolver.insert("foo", "${bar}");
        resolver.insert("bar", "${foo}");
        let resolver: Rc<dyn VarResolver> = Rc::new(resolver);
        assert_eq!(VarExpander::new([resolver]).expand("${foo}"), Err(VarError::ExpansionLimit));
    }

    /// Reports unknown variables encountered during expansion.
    #[test]
    fn var_expander_unknown_simple_var() {
        let expanded = var_expander().expand("${xyz}");
        let failed = match expanded {
            Ok(_) => false,
            Err(err) => matches!(err, VarError::NotPresent(name) if name == "xyz"),
        };
        assert!(failed);
    }
}
