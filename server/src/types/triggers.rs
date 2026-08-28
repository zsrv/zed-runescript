//! The trigger table — `src/resource/triggers.ts`.
//!
//! Trigger names are the word after `[` on a script header line
//! (`[proc,my_proc]`); this table says which match type the *second* word is
//! and whether that word declares the identifier or references it.
//!
//! The reference builds the table at load time: 26 literal entries
//! (`triggers.ts:22-49`) plus a generated block (`:53-83`) that expands each
//! incrementing trigger into `name1..nameN` and optional `nameu`/`namet`/
//! `named` variants. That expansion is done here at authoring time, so the
//! table is a plain `static`, with the generated rows kept in the same order
//! the reference generates them.

use super::MatchTypeId;

/// What a trigger name declares or references.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct TriggerInfo {
    /// The match type of the identifier named after the trigger.
    pub match_id: MatchTypeId,
    /// Whether that identifier is declared here (as opposed to referenced).
    pub declaration: bool,
}

const fn t(
    name: &'static str,
    match_id: MatchTypeId,
    declaration: bool,
) -> (&'static str, TriggerInfo) {
    (
        name,
        TriggerInfo {
            match_id,
            declaration,
        },
    )
}

/// The number of triggers: 26 literals, plus 17 x (1..5 + `u` + `t`) = 119,
/// plus `ai_queue`'s 1..20, plus `inv_button`'s 1..5 + `d` = 6.
pub const TRIGGER_COUNT: usize = 171;

static TRIGGERS: [(&str, TriggerInfo); TRIGGER_COUNT] = [
    t("proc", MatchTypeId::Proc, true),
    t("label", MatchTypeId::Label, true),
    t("queue", MatchTypeId::Queue, true),
    t("weakqueue", MatchTypeId::Queue, true),
    t("longqueue", MatchTypeId::Queue, true),
    t("strongqueue", MatchTypeId::Queue, true),
    t("softtimer", MatchTypeId::Softtimer, true),
    t("timer", MatchTypeId::Timer, true),
    t("ai_timer", MatchTypeId::Npc, false),
    t("if_button", MatchTypeId::Component, false),
    t("if_close", MatchTypeId::Interface, false),
    t("walktrigger", MatchTypeId::Walktrigger, true),
    t("ai_walktrigger", MatchTypeId::Npc, false),
    t("ai_spawn", MatchTypeId::Npc, false),
    t("ai_despawn", MatchTypeId::Npc, false),
    t("debugproc", MatchTypeId::Proc, true),
    t("login", MatchTypeId::Unknown, true),
    t("logout", MatchTypeId::Unknown, true),
    t("tutorial", MatchTypeId::Unknown, true),
    t("advancestat", MatchTypeId::Stat, false),
    t("changestat", MatchTypeId::Stat, false),
    t("mapzone", MatchTypeId::Unknown, true),
    t("mapzoneexit", MatchTypeId::Unknown, true),
    t("zone", MatchTypeId::Unknown, true),
    t("zoneexit", MatchTypeId::Unknown, true),
    t("command", MatchTypeId::Command, true),
    t("opnpc1", MatchTypeId::Npc, false),
    t("opnpc2", MatchTypeId::Npc, false),
    t("opnpc3", MatchTypeId::Npc, false),
    t("opnpc4", MatchTypeId::Npc, false),
    t("opnpc5", MatchTypeId::Npc, false),
    t("opnpcu", MatchTypeId::Npc, false),
    t("opnpct", MatchTypeId::Component, false),
    t("apnpc1", MatchTypeId::Npc, false),
    t("apnpc2", MatchTypeId::Npc, false),
    t("apnpc3", MatchTypeId::Npc, false),
    t("apnpc4", MatchTypeId::Npc, false),
    t("apnpc5", MatchTypeId::Npc, false),
    t("apnpcu", MatchTypeId::Npc, false),
    t("apnpct", MatchTypeId::Component, false),
    t("ai_apnpc1", MatchTypeId::Npc, false),
    t("ai_apnpc2", MatchTypeId::Npc, false),
    t("ai_apnpc3", MatchTypeId::Npc, false),
    t("ai_apnpc4", MatchTypeId::Npc, false),
    t("ai_apnpc5", MatchTypeId::Npc, false),
    t("ai_apnpcu", MatchTypeId::Npc, false),
    t("ai_apnpct", MatchTypeId::Component, false),
    t("ai_opnpc1", MatchTypeId::Npc, false),
    t("ai_opnpc2", MatchTypeId::Npc, false),
    t("ai_opnpc3", MatchTypeId::Npc, false),
    t("ai_opnpc4", MatchTypeId::Npc, false),
    t("ai_opnpc5", MatchTypeId::Npc, false),
    t("ai_opnpcu", MatchTypeId::Npc, false),
    t("ai_opnpct", MatchTypeId::Component, false),
    t("opobj1", MatchTypeId::Obj, false),
    t("opobj2", MatchTypeId::Obj, false),
    t("opobj3", MatchTypeId::Obj, false),
    t("opobj4", MatchTypeId::Obj, false),
    t("opobj5", MatchTypeId::Obj, false),
    t("opobju", MatchTypeId::Obj, false),
    t("opobjt", MatchTypeId::Component, false),
    t("apobj1", MatchTypeId::Obj, false),
    t("apobj2", MatchTypeId::Obj, false),
    t("apobj3", MatchTypeId::Obj, false),
    t("apobj4", MatchTypeId::Obj, false),
    t("apobj5", MatchTypeId::Obj, false),
    t("apobju", MatchTypeId::Obj, false),
    t("apobjt", MatchTypeId::Component, false),
    t("ai_apobj1", MatchTypeId::Obj, false),
    t("ai_apobj2", MatchTypeId::Obj, false),
    t("ai_apobj3", MatchTypeId::Obj, false),
    t("ai_apobj4", MatchTypeId::Obj, false),
    t("ai_apobj5", MatchTypeId::Obj, false),
    t("ai_apobju", MatchTypeId::Obj, false),
    t("ai_apobjt", MatchTypeId::Component, false),
    t("ai_opobj1", MatchTypeId::Obj, false),
    t("ai_opobj2", MatchTypeId::Obj, false),
    t("ai_opobj3", MatchTypeId::Obj, false),
    t("ai_opobj4", MatchTypeId::Obj, false),
    t("ai_opobj5", MatchTypeId::Obj, false),
    t("ai_opobju", MatchTypeId::Obj, false),
    t("ai_opobjt", MatchTypeId::Component, false),
    t("oploc1", MatchTypeId::Loc, false),
    t("oploc2", MatchTypeId::Loc, false),
    t("oploc3", MatchTypeId::Loc, false),
    t("oploc4", MatchTypeId::Loc, false),
    t("oploc5", MatchTypeId::Loc, false),
    t("oplocu", MatchTypeId::Loc, false),
    t("oploct", MatchTypeId::Component, false),
    t("aploc1", MatchTypeId::Loc, false),
    t("aploc2", MatchTypeId::Loc, false),
    t("aploc3", MatchTypeId::Loc, false),
    t("aploc4", MatchTypeId::Loc, false),
    t("aploc5", MatchTypeId::Loc, false),
    t("aplocu", MatchTypeId::Loc, false),
    t("aploct", MatchTypeId::Component, false),
    t("ai_aploc1", MatchTypeId::Loc, false),
    t("ai_aploc2", MatchTypeId::Loc, false),
    t("ai_aploc3", MatchTypeId::Loc, false),
    t("ai_aploc4", MatchTypeId::Loc, false),
    t("ai_aploc5", MatchTypeId::Loc, false),
    t("ai_aplocu", MatchTypeId::Loc, false),
    t("ai_aploct", MatchTypeId::Component, false),
    t("ai_oploc1", MatchTypeId::Loc, false),
    t("ai_oploc2", MatchTypeId::Loc, false),
    t("ai_oploc3", MatchTypeId::Loc, false),
    t("ai_oploc4", MatchTypeId::Loc, false),
    t("ai_oploc5", MatchTypeId::Loc, false),
    t("ai_oplocu", MatchTypeId::Loc, false),
    t("ai_oploct", MatchTypeId::Component, false),
    t("opplayer1", MatchTypeId::Unknown, false),
    t("opplayer2", MatchTypeId::Unknown, false),
    t("opplayer3", MatchTypeId::Unknown, false),
    t("opplayer4", MatchTypeId::Unknown, false),
    t("opplayer5", MatchTypeId::Unknown, false),
    t("opplayeru", MatchTypeId::Unknown, false),
    t("opplayert", MatchTypeId::Component, false),
    t("applayer1", MatchTypeId::Unknown, false),
    t("applayer2", MatchTypeId::Unknown, false),
    t("applayer3", MatchTypeId::Unknown, false),
    t("applayer4", MatchTypeId::Unknown, false),
    t("applayer5", MatchTypeId::Unknown, false),
    t("applayeru", MatchTypeId::Unknown, false),
    t("applayert", MatchTypeId::Component, false),
    t("ai_applayer1", MatchTypeId::Npc, false),
    t("ai_applayer2", MatchTypeId::Npc, false),
    t("ai_applayer3", MatchTypeId::Npc, false),
    t("ai_applayer4", MatchTypeId::Npc, false),
    t("ai_applayer5", MatchTypeId::Npc, false),
    t("ai_applayeru", MatchTypeId::Npc, false),
    t("ai_applayert", MatchTypeId::Component, false),
    t("ai_opplayer1", MatchTypeId::Npc, false),
    t("ai_opplayer2", MatchTypeId::Npc, false),
    t("ai_opplayer3", MatchTypeId::Npc, false),
    t("ai_opplayer4", MatchTypeId::Npc, false),
    t("ai_opplayer5", MatchTypeId::Npc, false),
    t("ai_opplayeru", MatchTypeId::Npc, false),
    t("ai_opplayert", MatchTypeId::Component, false),
    t("ai_queue1", MatchTypeId::Npc, false),
    t("ai_queue2", MatchTypeId::Npc, false),
    t("ai_queue3", MatchTypeId::Npc, false),
    t("ai_queue4", MatchTypeId::Npc, false),
    t("ai_queue5", MatchTypeId::Npc, false),
    t("ai_queue6", MatchTypeId::Npc, false),
    t("ai_queue7", MatchTypeId::Npc, false),
    t("ai_queue8", MatchTypeId::Npc, false),
    t("ai_queue9", MatchTypeId::Npc, false),
    t("ai_queue10", MatchTypeId::Npc, false),
    t("ai_queue11", MatchTypeId::Npc, false),
    t("ai_queue12", MatchTypeId::Npc, false),
    t("ai_queue13", MatchTypeId::Npc, false),
    t("ai_queue14", MatchTypeId::Npc, false),
    t("ai_queue15", MatchTypeId::Npc, false),
    t("ai_queue16", MatchTypeId::Npc, false),
    t("ai_queue17", MatchTypeId::Npc, false),
    t("ai_queue18", MatchTypeId::Npc, false),
    t("ai_queue19", MatchTypeId::Npc, false),
    t("ai_queue20", MatchTypeId::Npc, false),
    t("opheld1", MatchTypeId::Obj, false),
    t("opheld2", MatchTypeId::Obj, false),
    t("opheld3", MatchTypeId::Obj, false),
    t("opheld4", MatchTypeId::Obj, false),
    t("opheld5", MatchTypeId::Obj, false),
    t("opheldu", MatchTypeId::Obj, false),
    t("opheldt", MatchTypeId::Component, false),
    t("inv_button1", MatchTypeId::Component, false),
    t("inv_button2", MatchTypeId::Component, false),
    t("inv_button3", MatchTypeId::Component, false),
    t("inv_button4", MatchTypeId::Component, false),
    t("inv_button5", MatchTypeId::Component, false),
    t("inv_buttond", MatchTypeId::Component, false),
];

/// The names alone, derived from [`TRIGGERS`] at compile time so the two can
/// never drift.
static TRIGGER_NAMES: [&str; TRIGGER_COUNT] = trigger_names();

const fn trigger_names() -> [&'static str; TRIGGER_COUNT] {
    let mut names = [""; TRIGGER_COUNT];
    let mut i = 0;
    while i < TRIGGER_COUNT {
        names[i] = TRIGGERS[i].0;
        i += 1;
    }
    names
}

/// Look up a trigger by name — `runescriptTrigger[name]`.
pub fn trigger(name: &str) -> Option<&'static TriggerInfo> {
    // A linear scan: the trigger matcher only ever consults this for the first
    // word of a `[…]` header line, so it is nowhere near hot enough to justify
    // a runtime-built index.
    TRIGGERS
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, info)| info)
}

/// Every trigger name, in reference declaration order.
pub fn all_trigger_names() -> &'static [&'static str] {
    &TRIGGER_NAMES
}
