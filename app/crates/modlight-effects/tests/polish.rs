//! The effects' settings in Polish (`assets/port/l10n/EffectSettings.pl.tsv`).

use std::collections::BTreeSet;

use modlight_core::l10n::{Language, set_thread_language};
use modlight_editor::effects::{ParamKind, registry, setting_label, setting_labels};

/// Names of matrix cells, coordinates and colour formats, the same in every language.
fn notation(label: &str) -> bool {
    let b = label.as_bytes();
    matches!(
        b,
        [b'R' | b'G' | b'B' | b'A', b'r' | b'g' | b'b' | b'a' | b'o']
    ) || matches!(b, [b'X', b'0'..=b'9', b' ', b'Y', b'0'..=b'9'])
        || matches!(label, "X" | "Y" | "RGB332")
}

/// Every setting of every effect, and every choice of one, has its Polish. All six
/// hundred used to be English under the Polish names of the effects.
#[test]
fn every_setting_of_an_effect_has_its_polish() {
    modlight_effects::register();
    let mut shown = BTreeSet::new();
    for effect in registry().all() {
        for setting in effect.parameters() {
            if let ParamKind::Enum { options, .. } = &setting.kind {
                shown.extend(options.iter().map(|(label, _)| label.clone()));
            }
            shown.insert(setting.label);
        }
    }
    let table: Vec<(&str, &str)> = setting_labels().collect();
    let known: BTreeSet<&str> = table.iter().map(|(english, _)| *english).collect();
    let missing: Vec<&String> = shown
        .iter()
        .filter(|label| !notation(label) && !known.contains(label.as_str()))
        .collect();
    assert!(missing.is_empty(), "no Polish for {missing:?}");
    let stale: Vec<&&str> = known.iter().filter(|l| !shown.contains(**l)).collect();
    assert!(stale.is_empty(), "no effect has {stale:?}");
    assert!(
        table.windows(2).all(|two| two[0].0 < two[1].0),
        "the table is not sorted, or has a line twice"
    );
    assert!(table.iter().all(|(_, polish)| !polish.trim().is_empty()));

    set_thread_language(Some(Language::Polish));
    assert_eq!(setting_label("Corner radius"), "Promień narożnika");
    assert_eq!(setting_label("Rg"), "Rg");
    set_thread_language(Some(Language::English));
    assert_eq!(setting_label("Corner radius"), "Corner radius");
    set_thread_language(None);
}
