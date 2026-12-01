//! Port of `lib/api-scopes.ts`: the API-token scope lattice. Pure data and
//! pure functions, no database.
//!
//! Each scope answers a question somebody actually asks:
//!
//!   upload  Put files in. Cannot see, change or delete anything.   (ShareX)
//!   read    See files, folders and links. Cannot change anything.  (a viewer)
//!   write   Everything above, plus changing and deleting.          (the app)
//!   full    Everything, including administrator endpoints.
//!   links   Create short links. Nothing else at all.               (ShareX)
//!
//! `links` is not upstream (docs/SKELETON.md section 9, item 48): ShareX keeps
//! its uploaders in a plain text file, and its URL shortener is a second
//! uploader with a token of its own. `upload` does not create short links (an
//! upload token must not get more powerful than the day it was made), and
//! `write` would put the whole library into that file. So `links` grants
//! `shorten` alone: not `identify` either, so whoever finds the token learns
//! nothing about the account (no name, e-mail, role or quota from
//! `GET /api/me`) and lists no Downloads.
//!
//! They are deliberately NOT a rank. `upload`, `read` and `links` are
//! incomparable, so every comparison below is a SUBSET test over the
//! capability sets, never `a >= b`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenScope {
    Upload,
    /// Not upstream: short links only.
    Links,
    Read,
    Write,
    Full,
}

pub const TOKEN_SCOPES: [TokenScope; 5] =
    [TokenScope::Upload, TokenScope::Links, TokenScope::Read, TokenScope::Write, TokenScope::Full];

impl TokenScope {
    pub fn as_str(self) -> &'static str {
        match self {
            TokenScope::Upload => "upload",
            TokenScope::Links => "links",
            TokenScope::Read => "read",
            TokenScope::Write => "write",
            TokenScope::Full => "full",
        }
    }
}

impl std::fmt::Display for TokenScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a call needs, as opposed to what a token has. Every surface that
/// accepts a token names one; `identify` is granted by every scope except
/// `links` and asked for by `GET /api/me` and Downloads' reading routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenCapability {
    Identify,
    Upload,
    Read,
    Write,
    /// Not upstream: create a short link (`POST /api/shortlinks`). Part of
    /// `write` upstream, and still granted by it and by `full`.
    Shorten,
    Admin,
}

pub const TOKEN_CAPABILITIES: [TokenCapability; 6] = [
    TokenCapability::Identify,
    TokenCapability::Upload,
    TokenCapability::Read,
    TokenCapability::Write,
    TokenCapability::Shorten,
    TokenCapability::Admin,
];

use TokenCapability as C;

/// `GRANTS`
pub fn capabilities_of(scope: TokenScope) -> &'static [TokenCapability] {
    match scope {
        TokenScope::Upload => &[C::Identify, C::Upload],
        TokenScope::Links => &[C::Shorten],
        TokenScope::Read => &[C::Identify, C::Read],
        TokenScope::Write => &[C::Identify, C::Upload, C::Read, C::Write, C::Shorten],
        TokenScope::Full => &[C::Identify, C::Upload, C::Read, C::Write, C::Shorten, C::Admin],
    }
}

/// `SCOPE_FOR`: the narrowest scope that grants a capability - what a 403
/// tells the caller to go and create.
pub fn scope_for(capability: TokenCapability) -> TokenScope {
    match capability {
        // Every scope but `links` grants it, so `upload` is the narrowest of them.
        C::Identify => TokenScope::Upload,
        C::Upload => TokenScope::Upload,
        C::Read => TokenScope::Read,
        C::Write => TokenScope::Write,
        C::Shorten => TokenScope::Links,
        C::Admin => TokenScope::Full,
    }
}

/// The scope legacy rows are backfilled to (drizzle/0012_api_token_scopes.sql).
pub const LEGACY_TOKEN_SCOPE: TokenScope = TokenScope::Full;

/// `isTokenScope(value)`: the exact strings above and nothing else.
pub fn parse_token_scope(value: &str) -> Option<TokenScope> {
    TOKEN_SCOPES.into_iter().find(|s| s.as_str() == value)
}

pub fn is_token_scope(value: &str) -> bool {
    parse_token_scope(value).is_some()
}

pub fn scope_grants(scope: TokenScope, capability: TokenCapability) -> bool {
    capabilities_of(scope).contains(&capability)
}

/// May a token holding `current` be changed to `next` without creating a new
/// one? Only when `next` is a PROPER SUBSET of `current`; equal is refused too.
pub fn is_narrowing(current: TokenScope, next: TokenScope) -> bool {
    if current == next {
        return false;
    }
    capabilities_of(next).iter().all(|cap| capabilities_of(current).contains(cap))
}

/// Every scope a token at `current` may be narrowed to, for the UI to offer.
pub fn narrower_scopes(current: TokenScope) -> Vec<TokenScope> {
    TOKEN_SCOPES.into_iter().filter(|s| is_narrowing(current, *s)).collect()
}

#[cfg(test)]
mod tests {
    //! tests/unit/api-scopes.test.ts
    use super::*;
    use TokenScope::*;

    #[test]
    fn upload_only_tokens_have_exactly_one_power_beyond_identifying_themselves() {
        assert_eq!(capabilities_of(Upload), &[C::Identify, C::Upload]);
        assert!(scope_grants(Upload, C::Upload));
        assert!(!scope_grants(Upload, C::Read));
        assert!(!scope_grants(Upload, C::Write));
        assert!(!scope_grants(Upload, C::Admin));
    }

    #[test]
    fn a_read_token_sees_and_nothing_else() {
        assert!(scope_grants(Read, C::Read));
        assert!(!scope_grants(Read, C::Upload));
        assert!(!scope_grants(Read, C::Write));
    }

    #[test]
    fn a_write_token_has_everything_except_administrator_endpoints() {
        assert!(scope_grants(Write, C::Upload));
        assert!(scope_grants(Write, C::Read));
        assert!(scope_grants(Write, C::Write));
        assert!(!scope_grants(Write, C::Admin));
    }

    #[test]
    fn full_has_everything() {
        for cap in TOKEN_CAPABILITIES {
            assert!(scope_grants(Full, cap));
        }
    }

    #[test]
    fn every_scope_but_links_may_identify_itself() {
        for scope in TOKEN_SCOPES {
            assert_eq!(scope_grants(scope, C::Identify), scope != Links, "{scope}");
        }
    }

    /// Not upstream: the ShareX link shortener's scope.
    #[test]
    fn a_links_token_creates_short_links_and_nothing_else() {
        assert_eq!(capabilities_of(Links), &[C::Shorten]);
        for cap in TOKEN_CAPABILITIES {
            assert_eq!(scope_grants(Links, cap), cap == C::Shorten, "{cap:?}");
        }
    }

    #[test]
    fn short_links_belong_to_links_write_and_full() {
        for scope in TOKEN_SCOPES {
            assert_eq!(scope_grants(scope, C::Shorten), matches!(scope, Links | Write | Full), "{scope}");
        }
        assert_eq!(scope_for(C::Shorten), Links);
    }

    /// What every other scope could do before `links` existed, it still can,
    /// and nothing more (`shorten` is what `write` covered at that route).
    #[test]
    fn the_other_scopes_are_what_they_were() {
        let without_shorten = |scope: TokenScope| -> Vec<TokenCapability> {
            capabilities_of(scope).iter().copied().filter(|c| *c != C::Shorten).collect()
        };
        assert_eq!(without_shorten(Upload), [C::Identify, C::Upload]);
        assert_eq!(without_shorten(Read), [C::Identify, C::Read]);
        assert_eq!(without_shorten(Write), [C::Identify, C::Upload, C::Read, C::Write]);
        assert_eq!(without_shorten(Full), [C::Identify, C::Upload, C::Read, C::Write, C::Admin]);
        for scope in TOKEN_SCOPES {
            if scope_grants(scope, C::Write) {
                assert!(scope_grants(scope, C::Shorten), "{scope}");
            }
        }
    }

    #[test]
    fn names_for_every_capability_the_narrowest_scope_that_grants_it() {
        for cap in TOKEN_CAPABILITIES {
            let scope = scope_for(cap);
            assert!(scope_grants(scope, cap));
            for other in narrower_scopes(scope) {
                assert!(!scope_grants(other, cap));
            }
        }
    }

    #[test]
    fn allows_only_a_proper_subset() {
        assert!(is_narrowing(Full, Write));
        assert!(is_narrowing(Full, Read));
        assert!(is_narrowing(Full, Upload));
        assert!(is_narrowing(Write, Read));
        assert!(is_narrowing(Write, Upload));
        assert!(is_narrowing(Full, Links));
        assert!(is_narrowing(Write, Links));
    }

    #[test]
    fn refuses_every_widening() {
        assert!(!is_narrowing(Read, Write));
        assert!(!is_narrowing(Read, Full));
        assert!(!is_narrowing(Upload, Write));
        assert!(!is_narrowing(Write, Full));
        for wider in [Upload, Read, Write, Full] {
            assert!(!is_narrowing(Links, wider));
        }
    }

    #[test]
    fn refuses_a_no_op() {
        for scope in TOKEN_SCOPES {
            assert!(!is_narrowing(scope, scope));
        }
    }

    #[test]
    fn upload_read_and_links_are_incomparable() {
        for a in [Upload, Read, Links] {
            for b in [Upload, Read, Links] {
                assert!(!is_narrowing(a, b));
            }
        }
    }

    #[test]
    fn offers_only_legal_choices() {
        let mut full = narrower_scopes(Full);
        full.sort_by_key(|s| s.as_str());
        assert_eq!(full, vec![Links, Read, Upload, Write]);
        let mut write = narrower_scopes(Write);
        write.sort_by_key(|s| s.as_str());
        assert_eq!(write, vec![Links, Read, Upload]);
        assert!(narrower_scopes(Upload).is_empty());
        assert!(narrower_scopes(Read).is_empty());
        assert!(narrower_scopes(Links).is_empty());
    }

    #[test]
    fn agrees_with_the_capability_sets_it_compares() {
        for from in TOKEN_SCOPES {
            for to in TOKEN_SCOPES {
                if !is_narrowing(from, to) {
                    continue;
                }
                for cap in capabilities_of(to) {
                    assert!(scope_grants(from, *cap));
                }
                assert!(capabilities_of(to).len() < capabilities_of(from).len());
            }
        }
    }

    #[test]
    fn accepts_the_five_scopes_and_nothing_else() {
        for scope in TOKEN_SCOPES {
            assert!(is_token_scope(scope.as_str()));
        }
        for junk in ["", "FULL", "admin", "readwrite", "3", "Links", "link", "shorten", "identify"] {
            assert!(!is_token_scope(junk));
        }
    }

    #[test]
    fn backfills_legacy_rows_to_full() {
        assert_eq!(LEGACY_TOKEN_SCOPE, Full);
    }
}
