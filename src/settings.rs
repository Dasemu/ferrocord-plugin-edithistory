//! The plugin's settings and the filters they define.

use std::collections::BTreeMap;

use ferrocord_plugin_sdk::abi::SettingValue;

/// Where edits are tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Everywhere,
    ServersOnly,
    DmsOnly,
}

impl Scope {
    /// Parses the manifest `choices` value; unknown values mean everywhere.
    pub fn parse(s: &str) -> Self {
        match s {
            "servers only" => Self::ServersOnly,
            "DMs only" => Self::DmsOnly,
            _ => Self::Everywhere,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub remember: bool,
    pub scope: Scope,
    pub ignore_own: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            remember: false,
            scope: Scope::Everywhere,
            ignore_own: true,
        }
    }
}

impl Settings {
    /// From the values the host passes at load; missing or mistyped keys keep
    /// their defaults.
    pub fn from_map(m: &BTreeMap<String, SettingValue>) -> Self {
        let mut s = Self::default();
        for (k, v) in m {
            s.set(k, v);
        }
        s
    }

    /// Applies one changed value.
    pub fn set(&mut self, key: &str, value: &SettingValue) {
        match key {
            "remember" => {
                if let Some(b) = value.as_bool() {
                    self.remember = b;
                }
            }
            "ignore_own" => {
                if let Some(b) = value.as_bool() {
                    self.ignore_own = b;
                }
            }
            "scope" => {
                if let Some(v) = value.as_str() {
                    self.scope = Scope::parse(v);
                }
            }
            _ => {}
        }
    }

    /// Whether a message may be remembered and decorated.
    pub fn allows(&self, dm: bool, mine: bool) -> bool {
        if mine && self.ignore_own {
            return false;
        }
        match self.scope {
            Scope::Everywhere => true,
            Scope::ServersOnly => !dm,
            Scope::DmsOnly => dm,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_private() {
        let s = Settings::default();
        assert!(!s.remember);
        assert!(s.ignore_own);
        assert_eq!(s.scope, Scope::Everywhere);
        assert_eq!(Settings::from_map(&BTreeMap::new()), s);
    }

    #[test]
    fn scope_filter() {
        let mut s = Settings {
            ignore_own: false,
            ..Settings::default()
        };
        assert!(s.allows(true, false) && s.allows(false, false));
        s.scope = Scope::ServersOnly;
        assert!(!s.allows(true, false) && s.allows(false, false));
        s.scope = Scope::DmsOnly;
        assert!(s.allows(true, false) && !s.allows(false, false));
    }

    #[test]
    fn ignore_own_filter() {
        let mut s = Settings::default();
        assert!(!s.allows(false, true));
        assert!(s.allows(false, false));
        s.ignore_own = false;
        assert!(s.allows(false, true));
        s.scope = Scope::DmsOnly;
        assert!(!s.allows(false, true));
    }

    #[test]
    fn parses_host_values_and_ignores_bad_ones() {
        let mut m = BTreeMap::new();
        m.insert("remember".into(), SettingValue::Bool(true));
        m.insert("scope".into(), SettingValue::Str("DMs only".into()));
        m.insert("ignore_own".into(), SettingValue::Str("nope".into()));
        m.insert("other".into(), SettingValue::Int(3));
        let s = Settings::from_map(&m);
        assert!(s.remember);
        assert_eq!(s.scope, Scope::DmsOnly);
        assert!(s.ignore_own);
        let mut s = s;
        s.set("scope", &SettingValue::Str("servers only".into()));
        assert_eq!(s.scope, Scope::ServersOnly);
        s.set("scope", &SettingValue::Str("garbage".into()));
        assert_eq!(s.scope, Scope::Everywhere);
    }
}
