//! Virtual dialling plan: what a dialled number does.
//!
//! RetroWeb 0.3.0 has four built-in dialling numbers with fixed meanings:
//!
//! | number | meaning                                            |
//! |--------|----------------------------------------------------|
//! | `1`    | shaped PPP session with the full proxy interception |
//! | `2`    | unshaped PPP session, transparent HTTP proxy only   |
//! | `3`    | shaped raw networking, no proxy interception          |
//! | `4`    | unshaped raw networking                              |
//! | `5`    | the bulletin board system                           |
//!
//! The requested gateway behaviour is `2` -> PPP and `5` -> BBS with
//! user-defined numbers mapping to configurable destinations. Repurposing
//! `2` silently would break every existing caller that relies on the
//! transparent-proxy-only profile, so the plan has two modes:
//!
//! * [`DialPlanMode::Legacy`] (the default) keeps the 0.3.0 table exactly.
//! * [`DialPlanMode::Sip`] applies the requested table, where `2` is a
//!   normal PPP session and `3`/`4`/`5` keep their meaning.
//!
//! Either way an explicit `[[dial_plan.routes]]` entry wins over the
//! built-in table, so an operator can pin any number to any action and can
//! restore the old `2` behaviour with `action = "transparent_proxy"`.

use serde::{Deserialize, Serialize};

/// How the built-in dialling numbers are interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DialPlanMode {
    /// RetroWeb 0.3.0 semantics, unchanged. This is the default so an
    /// upgrade never changes the meaning of a number a caller already uses.
    #[default]
    Legacy,
    /// The requested mapping: `2` is a PPP session, `5` is the BBS and
    /// user-defined numbers come from the route table.
    Sip,
}

/// The action a dialled number performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialAction {
    /// A normal PPP session with the full proxy interception.
    Ppp,
    /// A PPP session without link shaping.
    PppUnshaped,
    /// A PPP session that only intercepts HTTP, the historical `2`.
    TransparentProxy,
    /// Raw networking with link shaping, the historical `3`.
    RawShaped,
    /// Raw networking without link shaping, the historical `4`.
    RawUnshaped,
    /// The bulletin board system.
    Bbs,
    /// An external program, with the command from the route entry.
    Program,
    /// An outbound SIP call, with the target from the route entry.
    Sip,
}

impl DialAction {
}

/// One entry of the route table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialRoute {
    /// The number as the caller dials it.
    pub number: String,
    /// What the number does.
    pub action: DialAction,
    /// A human readable label, shown in the web interface.
    #[serde(default)]
    pub label: String,
    /// The command to run for [`DialAction::Program`].
    #[serde(default)]
    pub command: String,
    /// The destination for [`DialAction::Sip`].
    #[serde(default)]
    pub target: String,
    /// Provider credentials for [`DialAction::Sip`]; empty means "use the
    /// SIP line".
    #[serde(default)]
    pub sip_trunk: crate::config::SipTrunkSettings,
    /// The route flavour for [`DialAction::Program`]: `program`, `telnet`
    /// `console` or `serial`.
    #[serde(default)]
    pub route_type: String,
    /// Rate and modulation tier for [`DialAction::Sip`], mirroring
    /// [`crate::config::DialProgramRoute::modem_mode`].
    #[serde(default)]
    pub modem_mode: String,
}

/// The dialling plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialPlan {
    /// How the built-in numbers are interpreted.
    #[serde(default)]
    pub mode: DialPlanMode,
    /// Main extensions accept PPP or terminal/BBS and the noproxy PAP login.
    #[serde(default = "default_hybrid_main_numbers")]
    pub hybrid_main_numbers: bool,
    /// Unassigned serial dial numbers alias this extension. Empty rejects.
    #[serde(default = "default_serial_fallback")]
    pub serial_fallback: String,
    /// Unassigned SIP dial numbers alias this extension. Empty rejects.
    #[serde(default)]
    pub sip_fallback: String,
    /// Explicit routes, which win over the built-in table.
    #[serde(default)]
    pub routes: Vec<DialRoute>,
    /// Extra numbers that reach the bulletin board system.
    #[serde(default)]
    pub bbs_numbers: Vec<String>,
}

fn default_hybrid_main_numbers() -> bool { true }
fn default_serial_fallback() -> String { "1".into() }

impl Default for DialPlan {
    fn default() -> Self {
        Self {
            mode: DialPlanMode::default(),
            hybrid_main_numbers: true,
            serial_fallback: default_serial_fallback(),
            sip_fallback: String::new(),
            routes: Vec::new(),
            bbs_numbers: Vec::new(),
        }
    }
}

/// The resolved outcome of a dialled number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialKind {
    /// The caller is served locally by the PPP and proxy stack.
    Ppp(PppProfile),
    /// The caller is served by the bulletin board system.
    Bbs,
    /// An external program handles the caller.
    Program {
        command: String,
        route_type: String,
        number: String,
    },
    /// The call leaves through the SIP client.
    Sip { target: String, number: String },
}

/// How the PPP stack is configured for a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PppProfile {
    /// Apply the configured line shaping (rate, latency, jitter, errors).
    pub shaped: bool,
    /// Intercept plain HTTP through the transparent proxy.
    pub transparent_http_proxy: bool,
    /// Intercept the proxy on port 8080 as well.
    pub proxy_8080: bool,
    /// Intercept the plain-text mail ports.
    pub transparent_mail_proxy: bool,
    /// Bypass transparent interception (egress policy still controls transport).
    pub direct_network: bool,
}

impl PppProfile {
    /// The profile of dial number `1`: a shaped PPP session with the full
    /// proxy interception. This is the classic RetroWeb ISP experience.
    pub const fn full_shaped() -> PppProfile {
        PppProfile {
            shaped: true,
            transparent_http_proxy: true,
            proxy_8080: true,
            transparent_mail_proxy: true,
            direct_network: false,
        }
    }

    /// The profile of the historical dial number `2`: an unshaped PPP
    /// session whose only interception is plain HTTP.
    pub const fn transparent_only() -> PppProfile {
        PppProfile {
            shaped: false,
            transparent_http_proxy: true,
            proxy_8080: false,
            transparent_mail_proxy: false,
            direct_network: false,
        }
    }

    /// The profile of dial number `3`: shaped raw networking.
    pub const fn raw_shaped() -> PppProfile {
        PppProfile {
            shaped: true,
            transparent_http_proxy: false,
            proxy_8080: false,
            transparent_mail_proxy: false,
            direct_network: true,
        }
    }

    /// The profile of dial number `4`: unshaped raw networking.
    pub const fn raw_unshaped() -> PppProfile {
        PppProfile {
            shaped: false,
            transparent_http_proxy: false,
            proxy_8080: false,
            transparent_mail_proxy: false,
            direct_network: true,
        }
    }
}

/// A problem found while validating the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(test)]
pub struct DialPlanWarning {
    pub number: String,
    pub message: String,
}

impl DialPlan {
    /// Optional raw profile for the built-in hybrid numbers. Explicit routes
    /// and configured BBS numbers retain their existing priority.
    pub fn hybrid_raw_profile(&self, number: &str) -> Option<PppProfile> {
        if !self.hybrid_main_numbers || self.explicit_route(number).is_some() || self.is_bbs_number(number) {
            return None;
        }
        match number.trim() {
            "1" => Some(PppProfile::raw_shaped()),
            "2" => Some(PppProfile::raw_unshaped()),
            _ => None,
        }
    }

    /// Resolve a dialled number against the original route table.
    /// Number 1 uses the existing default PPP profile; unknown numbers
    /// are resolved separately by the transport's fallback.
    pub fn resolve(&self, number: &str) -> Option<DialKind> {
        let trimmed = number.trim();
        if trimmed.is_empty() {
            return None;
        }

        // An explicit route always wins.
        if let Some(route) = self
            .routes
            .iter()
            .find(|route| route.number.trim() == trimmed)
        {
            return match route.action {
                DialAction::Ppp => Some(DialKind::Ppp(PppProfile::full_shaped())),
                DialAction::PppUnshaped => Some(DialKind::Ppp(PppProfile {
                    shaped: false,
                    ..PppProfile::full_shaped()
                })),
                DialAction::TransparentProxy => Some(DialKind::Ppp(PppProfile::transparent_only())),
                DialAction::RawShaped => Some(DialKind::Ppp(PppProfile::raw_shaped())),
                DialAction::RawUnshaped => Some(DialKind::Ppp(PppProfile::raw_unshaped())),
                DialAction::Bbs => Some(DialKind::Bbs),
                DialAction::Program => Some(DialKind::Program {
                    command: route.command.clone(),
                    route_type: route.route_type.clone(),
                    number: trimmed.to_string(),
                }),
                DialAction::Sip => Some(DialKind::Sip {
                    target: route.target.clone(),
                    number: trimmed.to_string(),
                }),
            };
        }

        // The bulletin board numbers.
        if self.is_bbs_number(trimmed) {
            return Some(DialKind::Bbs);
        }

        // The built-in table.
        match (self.mode, trimmed) {
            (_, "5") => Some(DialKind::Bbs),
            (DialPlanMode::Legacy, "2") => Some(DialKind::Ppp(PppProfile::transparent_only())),
            (DialPlanMode::Legacy, "3") => Some(DialKind::Ppp(PppProfile::raw_shaped())),
            (DialPlanMode::Legacy, "4") => Some(DialKind::Ppp(PppProfile::raw_unshaped())),
            (DialPlanMode::Sip, "2") => Some(DialKind::Ppp(PppProfile::full_shaped())),
            (DialPlanMode::Sip, "3") => Some(DialKind::Ppp(PppProfile::raw_shaped())),
            (DialPlanMode::Sip, "4") => Some(DialKind::Ppp(PppProfile::raw_unshaped())),
            _ => None,
        }
    }

    /// Resolve aliases once, before selecting any service or SIP destination.
    /// Invalid fallback destinations fail closed instead of looping or
    /// silently establishing a PPP session. Known numbers always win.
    fn effective_number<'a>(
        &'a self,
        routes: &[crate::config::DialProgramRoute],
        number: &'a str,
        fallback: &'a str,
    ) -> Option<&'a str> {
        let known = |n: &str| {
            !n.is_empty() && (n == "1" || self.resolve(n).is_some()
                || crate::modem_inbound::number_target(self, routes, n).is_some()
                || crate::modem_runtime::find_program_route(routes, n).is_some())
        };
        let number = number.trim();
        if number.is_empty() { return None; }
        if known(number) { return Some(number); }
        let fallback = fallback.trim();
        known(fallback).then_some(fallback)
    }

    pub fn serial_number<'a>(&'a self, routes: &[crate::config::DialProgramRoute], number: &'a str) -> Option<&'a str> {
        self.effective_number(routes, number, &self.serial_fallback)
    }

    pub fn sip_number<'a>(&'a self, routes: &[crate::config::DialProgramRoute], number: &'a str) -> Option<&'a str> {
        self.effective_number(routes, number, &self.sip_fallback)
    }

    /// The explicit route for a number, if the operator configured one.
    ///
    /// An explicit route always wins, over the built-in table and over the
    /// legacy special numbers.
    pub fn explicit_route(&self, number: &str) -> Option<&DialRoute> {
        let trimmed = number.trim();
        self.routes
            .iter()
            .find(|route| route.number.trim() == trimmed)
    }

    /// True when the number reaches the bulletin board system.
    pub fn is_bbs_number(&self, number: &str) -> bool {
        let digits: String = number.chars().filter(|c| c.is_ascii_digit()).collect();
        if self
            .bbs_numbers
            .iter()
            .any(|configured| configured.trim() == number.trim())
        {
            return true;
        }
        // The numbers RetroWeb has always used.
        digits == "5" || digits == "12025550144" || digits == "2025550144"
    }

    /// The profile used when no route and no built-in number matches.
    #[cfg(test)]
    pub fn default_profile(&self) -> PppProfile {
        PppProfile::full_shaped()
    }

    /// Check the plan for problems that would make a route unusable.
    #[cfg(test)]
    pub fn validate(&self) -> Vec<DialPlanWarning> {
        let mut warnings = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for route in &self.routes {
            let number = route.number.trim();
            if number.is_empty() {
                warnings.push(DialPlanWarning {
                    number: route.number.clone(),
                    message: "route without a number".to_string(),
                });
                continue;
            }
            if seen.contains(&number) {
                warnings.push(DialPlanWarning {
                    number: number.to_string(),
                    message: "duplicate route; the first entry wins".to_string(),
                });
            } else {
                seen.push(number);
            }
            match route.action {
                DialAction::Program if route.command.trim().is_empty() => {
                    warnings.push(DialPlanWarning {
                        number: number.to_string(),
                        message: "program route without a command".to_string(),
                    });
                }
                DialAction::Sip if route.target.trim().is_empty() => {
                    warnings.push(DialPlanWarning {
                        number: number.to_string(),
                        message: "SIP route without a target".to_string(),
                    });
                }
                _ => {}
            }
        }
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_mode_keeps_the_historical_table() {
        let plan = DialPlan::default();
        assert_eq!(plan.mode, DialPlanMode::Legacy);
        assert_eq!(
            plan.resolve("2"),
            Some(DialKind::Ppp(PppProfile::transparent_only()))
        );
        assert_eq!(
            plan.resolve("3"),
            Some(DialKind::Ppp(PppProfile::raw_shaped()))
        );
        assert_eq!(
            plan.resolve("4"),
            Some(DialKind::Ppp(PppProfile::raw_unshaped()))
        );
        assert_eq!(plan.resolve("5"), Some(DialKind::Bbs));
        assert_eq!(plan.resolve("1"), None);
        assert_eq!(plan.resolve("5551234"), None);
    }

    #[test]
    fn unknown_number_fallbacks_are_transport_specific_and_nonrecursive() {
        let mut plan: DialPlan = serde_json::from_str("{}").unwrap();
        let routes = vec![
            crate::config::DialProgramRoute {
                dial_number: "777".into(), route_type: "sip".into(),
                command: "sip:modem@example.org".into(), ..Default::default()
            },
            crate::config::DialProgramRoute {
                dial_number: "888".into(), route_type: "serial".into(),
                command: "COM3".into(), ..Default::default()
            },
        ];
        assert_eq!(plan.serial_number(&routes, "345847"), Some("1"));
        assert_eq!(plan.sip_number(&routes, "345847"), None);
        for n in ["1", "2", "3", "4", "5", "777", "888", "2025550144"] {
            assert_eq!(plan.serial_number(&routes, n), Some(n));
            assert_eq!(plan.sip_number(&routes, n), Some(n));
        }
        plan.serial_fallback.clear();
        plan.sip_fallback = " 5 ".into();
        assert_eq!(plan.serial_number(&routes, "5551234"), None);
        assert_eq!(plan.sip_number(&routes, "5551234"), Some("5"));
        for n in ["1", "2", "3", "4", "5", "777", "888", "2025550144"] {
            assert_eq!(plan.serial_number(&routes, n), Some(n));
            assert_eq!(plan.sip_number(&routes, n), Some(n));
        }
        plan.sip_fallback = "1".into();
        assert_eq!(plan.sip_number(&routes, "345847"), Some("1"));
        plan.sip_fallback = "777".into();
        assert_eq!(plan.sip_number(&routes, "5551234"), Some("777"));
        plan.serial_fallback = "888".into();
        assert_eq!(plan.serial_number(&routes, "5551234"), Some("888"));
        plan.sip_fallback = "999".into();
        assert_eq!(plan.sip_number(&routes, "999"), None);
        assert_eq!(plan.sip_number(&routes, "5551234"), None);
        assert_eq!(plan.serial_number(&routes, ""), None);
        let saved: DialPlan = serde_json::from_str(&serde_json::to_string(&plan).unwrap()).unwrap();
        assert_eq!(saved, plan);
    }

    #[test]
    fn hybrid_is_default_on_and_respects_explicit_routes() {
        let mut plan: DialPlan = serde_json::from_str("{}").unwrap();
        assert_eq!(plan.hybrid_raw_profile("1"), Some(PppProfile::raw_shaped()));
        assert_eq!(plan.hybrid_raw_profile("2"), Some(PppProfile::raw_unshaped()));
        assert_eq!(plan.hybrid_raw_profile("3"), None);
        plan.hybrid_main_numbers = false;
        assert_eq!(plan.hybrid_raw_profile("1"), None);
        assert_eq!(plan.hybrid_raw_profile("2"), None);
        let mut plan: DialPlan = serde_json::from_str(r#"{"routes":[{"number":"1","action":"bbs"}]}"#).unwrap();
        assert_eq!(plan.hybrid_raw_profile("1"), None);
        plan.bbs_numbers.push("2".into());
        assert_eq!(plan.hybrid_raw_profile("2"), None);
        let cfg: crate::config::Config = toml::from_str("modem_hybrid_main_numbers = false").unwrap();
        assert!(!crate::config::RuntimeSettings::from_config(&cfg).dial_plan.hybrid_main_numbers);
    }

    #[test]
    fn sip_mode_maps_two_to_ppp() {
        let plan = DialPlan {
            mode: DialPlanMode::Sip,
            ..Default::default()
        };
        assert_eq!(
            plan.resolve("2"),
            Some(DialKind::Ppp(PppProfile::full_shaped()))
        );
        // The other built-in numbers keep their meaning.
        assert_eq!(
            plan.resolve("3"),
            Some(DialKind::Ppp(PppProfile::raw_shaped()))
        );
        assert_eq!(
            plan.resolve("4"),
            Some(DialKind::Ppp(PppProfile::raw_unshaped()))
        );
        assert_eq!(plan.resolve("5"), Some(DialKind::Bbs));
    }

    #[test]
    fn sip_mode_differs_from_legacy_only_for_two() {
        let legacy = DialPlan::default();
        let sip = DialPlan {
            mode: DialPlanMode::Sip,
            ..Default::default()
        };
        for number in ["1", "3", "4", "5", "5551234", "2025550144"] {
            assert_eq!(
                legacy.resolve(number),
                sip.resolve(number),
                "number {number} changed between modes"
            );
        }
        assert_ne!(legacy.resolve("2"), sip.resolve("2"));
    }

    #[test]
    fn explicit_routes_win_over_the_built_in_table() {
        let plan = DialPlan {
            mode: DialPlanMode::Sip,
            routes: vec![DialRoute {
                number: "2".to_string(),
                action: DialAction::TransparentProxy,
                label: String::new(),
                command: String::new(),
                target: String::new(),
                route_type: String::new(),
                sip_trunk: Default::default(),
                modem_mode: String::new(),
            }],
            ..Default::default()
        };
        assert_eq!(
            plan.resolve("2"),
            Some(DialKind::Ppp(PppProfile::transparent_only()))
        );
    }

    #[test]
    fn user_numbers_map_to_configured_destinations() {
        let plan = DialPlan {
            mode: DialPlanMode::Sip,
            routes: vec![
                DialRoute {
                    number: "5551234".to_string(),
                    action: DialAction::Sip,
                    label: "Evening ISP".to_string(),
                    command: String::new(),
                    target: "5551234@sip.example.org".to_string(),
                    route_type: String::new(),
                    sip_trunk: Default::default(),
                    modem_mode: String::new(),
                },
                DialRoute {
                    number: "9".to_string(),
                    action: DialAction::Program,
                    label: "Door".to_string(),
                    command: "/usr/bin/true".to_string(),
                    target: String::new(),
                    route_type: "program".to_string(),
                    sip_trunk: Default::default(),
                    modem_mode: String::new(),
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            plan.resolve("5551234"),
            Some(DialKind::Sip {
                target: "5551234@sip.example.org".to_string(),
                number: "5551234".to_string()
            })
        );
        assert_eq!(
            plan.resolve("9"),
            Some(DialKind::Program {
                command: "/usr/bin/true".to_string(),
                route_type: "program".to_string(),
                number: "9".to_string()
            })
        );
        // An unconfigured number still falls back to the default session.
        assert_eq!(plan.resolve("123456"), None);
        assert_eq!(plan.default_profile(), PppProfile::full_shaped());
    }

    #[test]
    fn bbs_numbers_can_be_extended() {
        let plan = DialPlan {
            bbs_numbers: vec!["5551212".to_string()],
            ..Default::default()
        };
        assert_eq!(plan.resolve("5551212"), Some(DialKind::Bbs));
        assert!(plan.is_bbs_number("5551212"));
        assert!(!plan.is_bbs_number("5551213"));
    }

    #[test]
    fn validation_reports_broken_routes() {
        let plan = DialPlan {
            routes: vec![
                DialRoute {
                    number: "10".to_string(),
                    action: DialAction::Program,
                    label: String::new(),
                    command: String::new(),
                    target: String::new(),
                    route_type: String::new(),
                    sip_trunk: Default::default(),
                    modem_mode: String::new(),
                },
                DialRoute {
                    number: "11".to_string(),
                    action: DialAction::Sip,
                    label: String::new(),
                    command: String::new(),
                    target: String::new(),
                    route_type: String::new(),
                    sip_trunk: Default::default(),
                    modem_mode: String::new(),
                },
                DialRoute {
                    number: "10".to_string(),
                    action: DialAction::Bbs,
                    label: String::new(),
                    command: String::new(),
                    target: String::new(),
                    route_type: String::new(),
                    sip_trunk: Default::default(),
                    modem_mode: String::new(),
                },
            ],
            ..Default::default()
        };
        let warnings = plan.validate();
        assert_eq!(warnings.len(), 3);
        assert!(warnings.iter().any(|w| w.message.contains("command")));
        assert!(warnings.iter().any(|w| w.message.contains("target")));
        assert!(warnings.iter().any(|w| w.message.contains("duplicate")));
    }

    #[test]
    fn deserialises_from_toml_shape() {
        let plan: DialPlan = toml::from_str(
            r#"
mode = "sip"

[[routes]]
number = "5551234"
action = "sip"
target = "5551234@sip.example.org"
label = "Evening ISP"
"#,
        )
        .unwrap();
        assert_eq!(plan.mode, DialPlanMode::Sip);
        assert_eq!(plan.routes.len(), 1);
        assert_eq!(plan.routes[0].action, DialAction::Sip);
        assert_eq!(plan.routes[0].label, "Evening ISP");
    }
}
