//! Nerd Fonts v3.4.0 destination mappings shared by routing and the subset builder.
//! Keep one tuple per line: rebuild_symbols.py reads these tables directly.
//! Non-PUA entries are bundled fallbacks, not overrides of D2Coding.
//! Set ranges can overlap: MIT progress indicators share Font Awesome's range.
//! Font Awesome outlines come ONLY from official Font Awesome Free 6.5.1 webfont
//! TTFs under its LICENSE.txt font-file OFL-1.1 clause, never Nerd's SVG-derived FA.
//! 1,817 Nerd fa-* names -> 1,471/1,475 destinations, 1,458 official outlines;
//! ED8F, EE5D, F07F, F0B6 have no official counterpart. All 12 MIT progress icons
//! survive; final subset has 9,837 mappings and zero original Nerd fa-* outlines.
//! Sources/hashes/aliases: THIRD_PARTY_NOTICES.md and rebuild_symbols.py.
//! Rebuild (fonttools==4.67.0): python3 crates/herdr-android/rebuild_symbols.py
//! <work-dir>/NerdFontsSymbolsOnly.zip (pinned official inputs download beside it).

pub const INCLUDED: &[(u32, u32)] = &[
    (0xE000, 0xE00A), // Pomicons (OFL-1.1)
    (0xE0A0, 0xE0A3), // Powerline / Extra (MIT)
    (0xE0B0, 0xE0C8), // Powerline / Extra (MIT)
    (0xE0CA, 0xE0CA), // Powerline / Extra (MIT)
    (0xE0CC, 0xE0D7), // Powerline / Extra (MIT)
    (0xE200, 0xE2A9), // Font Awesome Extension (MIT; distinct from Font Awesome)
    (0xE300, 0xE3EB), // Weather (OFL-1.1)
    (0xE5FA, 0xE6FF), // Seti + custom (MIT)
    (0xE700, 0xE8EF), // Devicons (MIT)
    (0xEE00, 0xEE0B), // Nerd progress indicators (MIT)
    (0xED00, 0xF2FF), // Official FA Free 6.5.1 font outlines only (OFL-1.1); 4 missing mappings above
    (0xF400, 0xF533), // Octicons (MIT)
    (0xF0001, 0xF1AF0), // Material Design desktop font (Apache-2.0)
    (0x23FB, 0x23FE), // IEC power symbols (MIT)
    (0x2B58, 0x2B58), // IEC power symbols (MIT)
    (0x2630, 0x2630), // Powerline Extra (MIT)
    (0x2665, 0x2665), // Octicons (MIT)
    (0x26A1, 0x26A1), // Octicons (MIT)
    (0x276C, 0x2771), // Nerd heavy angle brackets (MIT)
];

// Excluded mappings must bypass D2Coding's unrelated private-use glyphs too.
// Enabling a set later is a single tuple move to INCLUDED, followed by a rebuild.
pub const EXCLUDED: &[(u32, u32)] = &[
    (0xEA60, 0xEC1E), // Codicons (CC-BY-4.0; outside the permitted licenses)
    (0xF300, 0xF381), // Font Logos (no upstream license)
];
