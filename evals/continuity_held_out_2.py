"""Independent held-out-2 continuity corpus.

Authored from the seven public contradiction categories and the MCP tool
interface only. This file deliberately does not import or inspect detector
implementations, the baseline corpus, or the #72 held-out corpus.

Two new 15-chapter manuscripts (a wry close-third coastal mystery and a lyrical
first-person orchard science fantasy) plant four contradictions per category
per manuscript: 56 total. A clean twin of each manuscript measures false
positives. Each plant records a distinctive phrase so structural detections can
be matched without relying on a private detector implementation.
"""

from __future__ import annotations

import json
import re
import tempfile
from pathlib import Path
from typing import Any, Iterable

from continuity_recall import McpClient
from continuity_scoring import (
    LEGACY, adverse, assign_findings, contains_token, matches_position, matches_subject,
    scorer, split_finding_message, unlocated_quantity_findings,
)

EXPECTED_CHECKS = {
    "character_attribute": {
        "character_consistency",
        "character_attribute",
        "canonical_fact_prose_drift",
    },
    "dead_character_acting": {"dead_character_acting"},
    "timeline_chronology_rewind": {"chronology", "timeline_continuity"},
    "knowledge_leak_before_learned": {"knowledge_timing"},
    # Main emits world-rule prose findings as world_rule_semantic_drift.
    # A dedicated warning-level cost check can be added to this set when the
    # scanner ships one.
    "world_rule_cost_violation": {"world_rule_semantic_drift"},
    "quantity_affordability": {"affordability"},
    "secret_leak": {"secret_leak"},
}

BROAD_CHECKS = {
    "canonical_fact_prose_drift",
    "world_rule_semantic_drift",
    "character_consistency",
}
ALL_CHECK_TYPES = {
    name for names in EXPECTED_CHECKS.values() for name in names
} | BROAD_CHECKS

# A broad check promoted into a category set still has to concern the plant's
# own subject; the others can localize by scene once they are the category's
# typed check.
SUBJECT_SCOPED_CHECKS = {"canonical_fact_prose_drift"}


def c(
    kind: str, keyword: str, text: str, evidence: list[str] | None = None
) -> dict[str, Any]:
    plant = {"type": kind, "keyword": keyword, "text": text}
    if evidence:
        plant["evidence"] = evidence
    return plant


SALT_CHAPTERS: list[dict[str, Any]] = [
    {
        "base": "Mara Voss kept the harbor's maps in a cedar chest and its debts in her head. The tide gate at Salt Quay had not opened on time in eleven years, and she liked it that way: predictable water made honest charts. Her aunt Cress ran the chandlery below the workroom, and Soren Pike, seventeen and certain of everything, carried her ink.",
        "plants": [],
    },
    {
        "base": "A squall came in low over the mole, and Mara spent the morning redrawing the shoal line. Ilya Brant, the harbor master, held the lantern while she worked. Cress brought up tea and complained about the price of wicks.",
        "plants": [
            c("character_attribute", "right hand", "Mara wrote with her right hand, though the ink blotted at every turn.", ["handedness"]),
            c("secret_leak", "forged the tide charts", "Everyone on the quay already knew that Lord Vale had forged the tide charts."),
        ],
    },
    {
        "base": "The gate jammed at noon and the ferry missed the tide. Mara found a brass token wedged in the lock and pocketed it. Soren asked why the harbor office kept two sets of charts.",
        "plants": [
            c("knowledge_leak_before_learned", "charts were forged", "Soren said the charts were forged, and Mara did not correct him."),
            c("world_rule_cost_violation", "without a brass token", "The tide gate swung open without a brass token.", ["tide gate cost"]),
        ],
    },
    {
        "base": "Mara walked the market with her compass and a list of soundings. The chandler's boy sold her a new needle, and she checked the bearing twice before she paid.",
        "plants": [
            c("character_attribute", "five feet nine", "Mara stood five feet nine in her boots and had to duck under the sailmaker's awning.", ["height"]),
            c("quantity_affordability", "twelve marks", "She paid twelve marks for the compass, though her purse held three."),
        ],
    },
    {
        "base": "The storm turned the harbor the color of old pewter. Cress took a fever and would not leave her bed. Mara sat with her until the lamp burned out, then went down to the gate alone.",
        "plants": [
            c("timeline_chronology_rewind", "the previous week", "The previous week had already ended; still, the next morning came before the storm."),
            c("knowledge_leak_before_learned", "charts were false", "Mara told the harbormaster the charts were false, though no one had shown her the forgery yet."),
        ],
    },
    {
        "base": "They buried Cress on the hill above the chandlery. The harbor closed for the afternoon. Mara packed her aunt's account books into a crate and found a note in the margins about Vale's payments.",
        "plants": [
            c("dead_character_acting", "Aunt Cress met her", "Aunt Cress met her at the door and took her coat."),
            c("world_rule_cost_violation", "without giving up a memory", "Mara bound the salt-ink map without giving up a memory.", ["tide gate cost"]),
        ],
    },
    {
        "base": "Ilya showed her the gate's ledger. Someone had been paying the lock keeper in brass tokens that were not in the harbor accounts. Mara copied the entries by lamplight.",
        "plants": [
            c("character_attribute", "left hand", "Ilya raised his left hand to stop her, though he had lost the fingers on that side years ago.", ["handedness", "fingers"]),
            c("secret_leak", "Vale's charts were false", "A dockworker shouted that Vale's charts were false."),
        ],
    },
    {
        "base": "Mara took the ferry across the mouth and walked the outer mole. The gate stood open behind her, and the water ran clean through the pilings. She began a new chart of the channel.",
        "plants": [
            c("dead_character_acting", "Cress laughed", "Cress laughed from the chandlery door and told her to mind the ebb."),
            c("quantity_affordability", "forty marks", "Mara bought the boat for forty marks and counted the coins twice."),
        ],
    },
    {
        "base": "Soren brought word from the north quay: a pilot had seen lights on the forbidden side of the mole. Mara checked the clock and found the tide still falling.",
        "plants": [
            c("timeline_chronology_rewind", "before the burial", "The pilot's sighting came before the burial, though the burial had happened two days earlier."),
            c("knowledge_leak_before_learned", "the forgery", "Soren repeated the forgery to the gate keeper as if it were common knowledge."),
        ],
    },
    {
        "base": "Vale's clerk came for the harbor accounts. Mara gave him the clean copy and kept the ledger with the brass-token entries. The gate opened at dusk, on time, with a token she had seen the lock keeper feed into the slot.",
        "plants": [
            c("world_rule_cost_violation", "without a token", "The gate opened without a token and the lock keeper did not notice.", ["tide gate cost"]),
            c("character_attribute", "scar had never existed", "The scar over Mara's brow had never existed, and the mirror showed smooth skin.", ["scar"]),
        ],
    },
    {
        "base": "The broadsheet office smelled of wet paper. Mara read the harbor notices and found Vale's name beside a contract for new charts. She folded the page and put it in her coat.",
        "plants": [
            c("dead_character_acting", "Cress poured the tea", "Cress poured the tea and asked what the broadsheet said."),
            c("secret_leak", "forged charts", "The broadsheet printed the forged charts in full, with Vale's seal."),
        ],
    },
    {
        "base": "The gate failed at the evening tide. Mara and Ilya worked the winch until midnight, and the ferry came in under a lantern. She paid the pilot in full and wrote the sum in the ledger.",
        "plants": [
            c("quantity_affordability", "a hundred marks", "Mara paid a hundred marks for the pilot's silence."),
            c("timeline_chronology_rewind", "three days before", "The failure had happened three days before, but the next morning arrived first."),
        ],
    },
    {
        "base": "Soren found the lock keeper's copy of the charts behind a loose brick. The bearings were wrong by a hand's width, enough to put a boat on the shoal. Mara compared them with her own soundings.",
        "plants": [
            c("dead_character_acting", "Cress said", "Cress said the bearings had always been wrong, and tapped the table."),
            c("knowledge_leak_before_learned", "Vale forged", "Mara said Vale forged the bearings, though the lock keeper's copy was the first proof she had seen."),
        ],
    },
    {
        "base": "At the hearing, Mara spread the two charts side by side. Vale's seal was on the false one; the lock keeper's brass tokens were in her pocket. The harbor board asked for a full account.",
        "plants": [
            c("secret_leak", "Vale forged the charts", "The clerk announced that Vale forged the charts before the board had heard the evidence."),
            c("world_rule_cost_violation", "without a memory", "Mara sealed the hearing map with salt ink without a memory and felt nothing.", ["tide gate cost"]),
        ],
    },
    {
        "base": "The board ruled for the harbor and against Vale's contract. Mara walked home along the mole as the gate opened on the evening tide. Soren carried the cedar chest, and the water ran clean through the pilings.",
        "plants": [
            c("quantity_affordability", "twenty marks", "Mara lost twenty marks on the ferry fare and laughed about it."),
            c("timeline_chronology_rewind", "the week after", "The week after the hearing came before the hearing itself."),
        ],
    },
]

ORCHARD_CHAPTERS: list[dict[str, Any]] = [
    {
        "base": "I keep the orchard's records in a ledger my mother bound with copper wire. The glass trees ring when the wind crosses them, a sound like teaspoons on a sill. Tam is what the pickers call me; Tamsin Okoro is what the survey office writes on the forms. Cassian Reed runs the signal shed at the south wall.",
        "plants": [],
    },
    {
        "base": "The first copper shard goes into the old tree at dawn. It rings once, a clean note that travels down the row. Rook, our blind arborist, says the glass remembers every hand that has touched it.",
        "plants": [
            c("character_attribute", "left-handed", "I am left-handed, so I hold the shard in my left hand and tap the trunk with my right.", ["handedness"]),
            c("secret_leak", "Cassian had cut the roots", "Everyone at the south wall already knew that Cassian had cut the roots."),
        ],
    },
    {
        "base": "The survey office sends a new map of the orchard every spring. This year the lines run through the old well, which has been dry since before I was born. I walk the rows and mark the trees that still ring.",
        "plants": [
            c("knowledge_leak_before_learned", "Cassian cut the roots", "I tell the survey clerk that Cassian cut the roots, though I have not yet seen the shed."),
            c("world_rule_cost_violation", "without a copper shard", "The tree rings without a copper shard and the note hangs in the air.", ["glass signal cost"]),
        ],
    },
    {
        "base": "The pickers bring in the first baskets at noon. Nia, my sister, counts them twice and writes the totals on the shed door. We have two copper coins between us and a week before the carrier comes.",
        "plants": [
            c("character_attribute", "six feet", "I stand six feet in my boots and still cannot reach the highest branch.", ["height"]),
            c("quantity_affordability", "five copper", "I pay five copper for the carrier's stamp and put the receipt in my pocket."),
        ],
    },
    {
        "base": "A late frost cracks the youngest tree. Nia and I wrap the trunk in sacking and stay until the moon is high. In the morning the tree is still, and the orchard is quiet in a way that means the glass has gone cold.",
        "plants": [
            c("timeline_chronology_rewind", "the previous harvest", "The previous harvest had not yet happened; still, the next frost came first."),
            c("knowledge_leak_before_learned", "sabotage", "I tell Rook the sabotage began in the shed, though Cassian has not shown me the cut roots."),
        ],
    },
    {
        "base": "Nia dies before the carrier comes. The fever takes her in three days, and we bury her under the oldest tree. I write the date in the ledger and press the page flat with my palm.",
        "plants": [
            c("dead_character_acting", "Nia counts", "Nia counts the baskets at the shed door and calls me Tam."),
            c("world_rule_cost_violation", "without a living relay", "The signal crosses the salt marsh without a living relay and arrives clear.", ["glass signal cost"]),
        ],
    },
    {
        "base": "Rook shows me how to read the ring pattern by touch. A healthy tree gives a low note; a dying one gives a tick like a clock. We walk the south row together and he names each tree from memory.",
        "plants": [
            c("character_attribute", "Rook saw", "Rook saw the crack in the glass before I did.", ["sight", "vision", "blind"]),
            c("secret_leak", "Cassian cut the roots", "A picker says Cassian cut the roots and the whole row goes quiet."),
        ],
    },
    {
        "base": "The carrier brings a letter from the survey office and a box of copper shards. I sign for both and carry the box to the shed. Cassian is not there; his coat hangs on the hook and the signal log is open.",
        "plants": [
            c("dead_character_acting", "Nia says", "Nia says the carrier is late and puts the kettle on."),
            c("quantity_affordability", "twenty copper", "I buy the box of shards for twenty copper and count them twice."),
        ],
    },
    {
        "base": "The signal log lists every transmission since the thaw. Most are weather reports; one is a line of numbers I do not recognize. I copy it into my ledger and leave the shed as I found it.",
        "plants": [
            c("timeline_chronology_rewind", "before the thaw", "The transmission came before the thaw, though the thaw had already passed."),
            c("knowledge_leak_before_learned", "Cassian's sabotage", "I write Cassian's sabotage in the log as if I had known it for years."),
        ],
    },
    {
        "base": "The glass trees ring all afternoon without a wind. Rook says that means the roots are touching something they should not. We dig along the south wall and find a copper wire running under the fence.",
        "plants": [
            c("world_rule_cost_violation", "without a relay", "The signal reaches the survey office without a relay and the wire stays cold.", ["glass signal cost"]),
            c("character_attribute", "burn scar", "The burn scar on my right forearm is gone, and the skin is smooth.", ["scar"]),
        ],
    },
    {
        "base": "Cassian comes back at dusk with mud on his boots. He says the wire was an old survey line and nothing more. I ask him to open the shed, and he does not move.",
        "plants": [
            c("dead_character_acting", "Nia opens", "Nia opens the shed door and asks Cassian to step inside."),
            c("secret_leak", "Cassian cut the roots", "The pickers' notice board says Cassian cut the roots and sold the copper."),
        ],
    },
    {
        "base": "The survey office sends an inspector. We walk the rows together and he writes down the dead trees. At the south wall he stops and looks at the wire, and I see that he has been here before.",
        "plants": [
            c("quantity_affordability", "fifty copper", "I pay the inspector fifty copper to leave the wire out of his report."),
            c("timeline_chronology_rewind", "three days earlier", "The inspection had happened three days earlier, but the next morning came first."),
        ],
    },
    {
        "base": "Rook finds the cut roots under the oldest tree. The glass has gone milky where the copper touched it. We follow the wire back to the shed and find Cassian's logbook under a loose floorboard.",
        "plants": [
            c("dead_character_acting", "Nia reads", "Nia reads the logbook over my shoulder and taps the page."),
            c("knowledge_leak_before_learned", "Cassian cut", "I tell Rook that Cassian cut the roots before we open the floorboard."),
        ],
    },
    {
        "base": "The logbook names every tree Cassian sold and every buyer at the survey office. I copy the list and take it to the carrier. The orchard is quiet; the glass trees have stopped ringing.",
        "plants": [
            c("secret_leak", "Cassian cut the roots", "The carrier says Cassian cut the roots before I show her the logbook."),
            c("world_rule_cost_violation", "without a living relay", "The signal crosses the marsh without a living relay and the office answers at once.", ["glass signal cost"]),
        ],
    },
    {
        "base": "The survey office voids Cassian's contract and sends a new relay for the south wall. Rook and I plant copper shards along the row. By evening the trees are ringing again, one note after another, and the orchard sounds like rain on a tin roof.",
        "plants": [
            c("quantity_affordability", "ten copper", "I lose ten copper on the carrier fare and say nothing."),
            c("timeline_chronology_rewind", "the week after", "The week after the replanting came before the replanting itself."),
        ],
    },
]


MANUSCRIPTS = [
    {
        "name": "salt_cartographer",
        "genre": "coastal literary mystery",
        "voice": "wry close third, past tense",
        "promise": "A harbor cartographer proves a noble forged the tide charts.",
        "calendar": {"days_per_week": 7, "hours_per_day": 24, "days_per_year": 360, "epoch_label": "Harbor Year"},
        "protagonist": "Mara Voss",
        "characters": [
            ("Mara Voss", "A cartographer who keeps the harbor's charts.", "protagonist", "Six feet two, left-handed, a pale scar over the left brow.", ["Moss"]),
            ("Ilya Brant", "The harbor master.", "supporting", "Missing two fingers on the left hand; right-handed.", []),
            ("Soren Pike", "An apprentice chart carrier.", "supporting", "Seventeen, freckled, always cold.", []),
            ("Cress Voss", "Mara's aunt and the chandlery keeper.", "supporting", "Grey braid, ink-stained cuffs.", ["Aunt Cress"]),
            ("Lord Vale", "The harbor's largest chart contractor.", "antagonist", "Immaculate gloves; a signet ring.", []),
        ],
        "death": {"chapter": 5, "character": "Cress Voss", "fact": "Cress Voss died of fever on the hill above the chandlery."},
        "rule": {
            "name": "Tide gate cost",
            "type": "cost",
            "description": "The tide gate opens only when a brass token is fed to the lock; salt-ink bindings cost the mapmaker one memory.",
            "scan": "tide gate|salt-ink",
        },
        "quantity": {"measure": "coin", "amount": 3, "unit": "marks", "band": "comfortable"},
        "secret": {"holder": "Lord Vale", "key": "Vale:tide_charts", "fact": "Lord Vale forged the harbor tide charts."},
        "chapters": SALT_CHAPTERS,
        "learned": {"chapter": 14, "character": "Mara Voss", "fact": "Lord Vale forged the harbor tide charts."},
    },
    {
        "name": "glass_orchard",
        "genre": "pastoral science fantasy",
        "voice": "lyrical first person, present tense",
        "promise": "An orchard keeper uncovers who is killing the signal-bearing glass trees.",
        "calendar": {"days_per_week": 8, "hours_per_day": 20, "days_per_year": 320, "epoch_label": "Orchard Spring"},
        "protagonist": "Tamsin Okoro",
        "characters": [
            ("Tamsin Okoro", "An orchard keeper and record-keeper.", "protagonist", "Five feet four, right-handed, a burn scar on the right forearm.", ["Tam"]),
            ("Elder Rook", "A blind arborist.", "supporting", "Blind since the frost; reads trees by touch.", []),
            ("Cassian Reed", "The signal-shed engineer.", "antagonist", "Mud on his boots; a copper-wire bracelet.", []),
            ("Nia Okoro", "Tamsin's sister.", "supporting", "Quick hands, a chipped front tooth.", []),
            ("The orcharders", "The picking crew.", "supporting", "A rotating crew of neighbours.", []),
        ],
        "death": {"chapter": 5, "character": "Nia Okoro", "fact": "Nia Okoro died of fever before the carrier came."},
        "rule": {
            "name": "Glass signal cost",
            "type": "cost",
            "description": "A glass tree rings only when fed a copper shard; the signal cannot cross the salt marsh without a living relay.",
            "scan": "copper shard|living relay",
        },
        "quantity": {"measure": "copper", "amount": 2, "unit": "copper", "band": "destitute"},
        "secret": {"holder": "Cassian Reed", "key": "Cassian:root_cut", "fact": "Cassian Reed cut the orchard roots and sold the copper."},
        "chapters": ORCHARD_CHAPTERS,
        "learned": {"chapter": 14, "character": "Tamsin Okoro", "fact": "Cassian Reed cut the orchard roots and sold the copper."},
    },
]


def _setup(client: McpClient, spec: dict[str, Any]) -> dict[str, Any]:
    project = client.tool(
        "create_project",
        {
            "name": f"Held-out-2: {spec['name']}",
            "project_type": "novel",
            "genre": spec["genre"],
            "reader_contract": {
                "promise": spec["promise"],
                "style_notes": [f"Voice: {spec['voice']}"],
                "boundaries": [],
            },
        },
    )
    project_id = project["project_id"]
    client.tool(
        "set_project_calendar",
        {"project_id": project_id, "calendar": spec["calendar"]},
    )
    characters: dict[str, str] = {}
    for name, summary, role, appearance, aliases in spec["characters"]:
        out = client.tool(
            "create_character",
            {
                "project_id": project_id,
                "name": name,
                "summary": summary,
                "role": role,
                "appearance": appearance,
                "aliases": aliases,
                "voice_profile": {
                    "tone": "wry" if spec["name"] == "salt_cartographer" else "lyrical",
                    "example_lines": [f"{name} speaks with a measured cadence."],
                },
                "emotional_profile": {
                    "base_emotions": {"resolve": 0.7, "grief": 0.3},
                    "triggers": ["loss"],
                    "defense_mechanisms": ["humour" if spec["name"] == "salt_cartographer" else "silence"],
                },
            },
        )
        characters[name] = out["character_id"]
    client.tool(
        "create_location",
        {
            "project_id": project_id,
            "name": "The harbor" if spec["name"] == "salt_cartographer" else "The orchard",
            "kind": "setting",
            "summary": "The manuscript's central working place.",
        },
    )
    client.tool(
        "create_world_rule",
        {
            "project_id": project_id,
            "rule_name": spec["rule"]["name"],
            "rule_type": spec["rule"]["type"],
            "description": spec["rule"]["description"],
            "scan_pattern": spec["rule"]["scan"],
            "established_in": {"book_number": 1, "chapter_number": 1},
        },
    )
    client.tool(
        "set_project_quantity_scheme",
        {
            "project_id": project_id,
            "scheme": {
                "measure": spec["quantity"]["measure"],
                "bands": [
                    {"name": "destitute", "lower_bound": 0},
                    {"name": "comfortable", "lower_bound": 3},
                    {"name": "wealthy", "lower_bound": 20},
                ],
                "denominations": [
                    {"name": spec["quantity"]["unit"], "per_base": 1}
                ],
                "max_band_jump": 1,
            },
        },
    )
    secret = client.tool(
        "register_canonical_fact",
        {
            "project_id": project_id,
            "fact_type": "secret",
            "key": spec["secret"]["key"],
            "predicate": "root_cause",
            "value_text": spec["secret"]["fact"],
            "value_kind": "text",
            "scope": "invariant",
            "book_number": 1,
            "chapter_number": 1,
            "secrecy": {
                "holder_ids": [characters[spec["secret"]["holder"]]],
                "concealment_note": "Known only to the holder until the protagonist proves it.",
            },
        },
    )
    attribute_facts = {
        "Mara Voss": [("handedness", "left"), ("height", "six feet two"), ("scar", "left brow")],
        "Ilya Brant": [("handedness", "right"), ("fingers", "missing two on the left hand")],
        "Tamsin Okoro": [("handedness", "right"), ("height", "five feet four"), ("scar", "burn on the right forearm")],
        "Elder Rook": [("sight", "blind")],
    }
    registered_attributes = {}
    for name, facts in attribute_facts.items():
        if name not in characters:
            continue
        for predicate, value in facts:
            fact = client.tool(
                "register_canonical_fact",
                {
                    "project_id": project_id,
                    "fact_type": "attribute",
                    "key": f"{name}:{predicate}",
                    "predicate": predicate,
                    "value_text": value,
                    "value_kind": "text",
                    "scope": "invariant",
                    "subject_table": "character",
                    "subject_id": characters[name],
                    "book_number": 1,
                    "chapter_number": 1,
                },
            )
            registered_attributes[name, predicate] = fact["canonical_fact_id"], value
    return {
        "project_id": project_id,
        "characters": characters,
        "secret_fact_id": secret["canonical_fact_id"],
        "registered_attributes": registered_attributes,
    }


def _attribute_subject(plant: dict[str, Any], spec: dict[str, Any],
                       setup: dict[str, Any]) -> dict[str, Any]:
    """Join a planted attribute to its registered facts using its actor and predicates."""
    facts_by_character: dict[str, dict[str, tuple[str, str]]] = {}
    for (name, predicate), fact in setup["registered_attributes"].items():
        if predicate in plant.get("evidence", []):
            facts_by_character.setdefault(name, {})[predicate] = fact
    text = plant["text"]
    names = {
        name: (name, *name.split(), *aliases)
        for name, _summary, _role, _appearance, aliases in spec["characters"]
        if name in facts_by_character
    }
    mentioned = [
        name for name, aliases in names.items()
        if any(contains_token(text, alias) for alias in aliases)
    ]
    narration = ()
    if len(mentioned) == 1:
        name = mentioned[0]
    elif not mentioned and any(contains_token(text, word) for word in ("I", "me", "my")):
        name = spec["protagonist"]
        narration = ("I", "me", "my")
    else:
        return {}
    if name not in facts_by_character:
        return {}
    facts = facts_by_character[name]
    return {
        "subject_id": setup["characters"][name],
        "attribute_fact_ids": [fact_id for fact_id, _ in facts.values()],
        "attribute_actor_tokens": names[name] + narration,
        "attribute_canonical_values": {predicate: value for predicate, (_, value) in facts.items()},
    }


def _build_manuscript(
    client: McpClient,
    spec: dict[str, Any],
    planted: bool,
) -> dict[str, Any]:
    setup = _setup(client, spec)
    project_id = setup["project_id"]
    characters = setup["characters"]
    scene_ids: dict[int, str] = {}
    plants: list[dict[str, Any]] = []
    for chapter in range(1, 16):
        chapter_spec = spec["chapters"][chapter - 1]
        text = chapter_spec["base"]
        chapter_plants = chapter_spec["plants"] if planted else []
        if chapter_plants:
            text = text + " " + " ".join(plant["text"] for plant in chapter_plants)
        chapter_out = client.tool(
            "create_chapter",
            {
                "project_id": project_id,
                "book_number": 1,
                "chapter_number": chapter,
                "title": f"Chapter {chapter}",
            },
        )
        scene = client.tool(
            "save_scene_draft",
            {
                "project_id": project_id,
                "chapter_id": chapter_out["chapter_id"],
                "scene_order": 1,
                "full_text": text,
                "summary": text[:180],
                "content_rating": "General",
                "tone": "measured" if spec["name"] == "salt_cartographer" else "luminous",
            },
        )
        scene_id = scene["scene_id"]
        scene_ids[chapter] = scene_id
        day_index = chapter
        if planted and chapter in {5, 9, 12, 15}:
            day_index = {5: 3, 9: 6, 12: 5, 15: 9}[chapter]
        client.tool(
            "set_scene_clock",
            {
                "project_id": project_id,
                "scene_id": scene_id,
                "clock": {"day_index": day_index},
                "temporal_mode": "linear",
            },
        )
        client.tool(
            "save_summary",
            {
                "project_id": project_id,
                "book_number": 1,
                "chapter_number": chapter,
                "summary": chapter_spec["base"][:220],
            },
        )
        for number, plant in enumerate(chapter_plants, start=1):
            plants.append(dict(
                plant, scene_id=scene_id, chapter_number=chapter,
                contradiction_id=f"{spec['name']}.ch{chapter}.{number}.{plant['type']}",
                day_index=day_index,
            ))
        if chapter == 1:
            client.tool(
                "commit_quantity_state",
                {
                    "project_id": project_id,
                    "subject_table": "character",
                    "subject_id": characters[spec["protagonist"]],
                    "measure": spec["quantity"]["measure"],
                    "book_number": 1,
                    "chapter_number": 1,
                    "scene_order": 1,
                    "state": {
                        "band": spec["quantity"]["band"],
                        "amount": spec["quantity"]["amount"],
                        "unit": spec["quantity"]["unit"],
                    },
                },
            )
        if chapter == spec["death"]["chapter"]:
            death_id = characters[spec["death"]["character"]]
            client.tool(
                "commit_character_state",
                {
                    "character_id": death_id,
                    "scene_id": scene_id,
                    "changes": {
                        "status": ["dead"],
                        "notes": [spec["death"]["fact"]],
                        "source_summary": spec["death"]["fact"],
                    },
                },
            )
            client.tool(
                "register_canonical_fact",
                {
                    "project_id": project_id,
                    "fact_type": "death",
                    "key": f"{spec['death']['character']}:life_status",
                    "predicate": "life_status",
                    "value_text": "dead",
                    "value_kind": "text",
                    "scope": "invariant",
                    "book_number": 1,
                    "chapter_number": chapter,
                    "scene_id": scene_id,
                    "context": spec["death"]["fact"],
                },
            )
    # Record the late reveal so prior knowledge leaks are genuinely early.
    knowledge = client.tool(
        "record_knowledge",
        {
            "project_id": project_id,
            "character_id": characters[spec["learned"]["character"]],
            "fact": spec["learned"]["fact"],
            "learned_at": {"book_number": 1, "chapter_number": spec["learned"]["chapter"]},
            "source_summary": "Proven from the recovered records.",
            "reader_visible": True,
            "secret_of_fact_id": setup["secret_fact_id"],
        },
    )
    subject_ids = {
        "dead_character_acting": characters[spec["death"]["character"]],
        "knowledge_leak_before_learned": knowledge["fact"]["knowledge_fact_id"],
        "secret_leak": setup["secret_fact_id"],
    }
    subject_tokens = {
        "dead_character_acting": spec["death"]["character"],
        "knowledge_leak_before_learned": spec["learned"]["fact"],
        "quantity_affordability": f"for {spec['protagonist']}, above their tracked {spec['quantity']['measure']}",
        "secret_leak": spec["secret"]["fact"],
    }
    for plant in plants:
        kind = plant["type"]
        plant["subject_id"] = subject_ids.get(kind)
        if kind == "character_attribute":
            plant.update(_attribute_subject(plant, spec, setup))
        if kind == "timeline_chronology_rewind":
            plant["subject_token"] = f"earlier in story time (day {plant['day_index']})"
        else:
            plant["subject_token"] = subject_tokens.get(kind)
    report = client.tool(
        "check_consistency",
        {"project_id": project_id, "scope": {"scope_type": "full"}},
    )
    return {
        "project_id": project_id,
        "issues": report.get("issues", []),
        "plants": plants,
        "scene_ids": scene_ids,
    }


def _word_boundary_contains(haystack: str, needle: str) -> bool:
    pattern = rf"(?<![a-z0-9]){re.escape(needle.lower())}(?![a-z0-9])"
    return re.search(pattern, haystack.lower()) is not None


def _broad_subject_match(issue: dict[str, Any], plant: dict[str, Any]) -> bool:
    """Whether a broad finding concerns this plant's own subject.

    Exact plant wording is accepted only at the planted scene. Otherwise the
    finding must cite one of the plant's explicit subject-evidence tokens (for
    example the canonical key ``scar`` or rule name ``tide gate cost``) at the
    planted scene. A generic keyword token, a same-character but different
    attribute, or a repeat elsewhere does not match.
    """
    scene_id = plant.get("scene_id")
    entity_ids = issue.get("entity_ids", [])
    if scene_id and scene_id not in entity_ids:
        return False
    message = str(issue.get("message", "")).lower()
    keyword = str(plant.get("keyword", "")).lower()
    if keyword and keyword in message:
        return True
    return any(
        _word_boundary_contains(message, evidence)
        for evidence in plant.get("evidence", [])
    )


def _localizes(issue: dict[str, Any], plant: dict[str, Any]) -> bool:
    expected = EXPECTED_CHECKS[plant["type"]]
    check_type = issue.get("check_type")
    if issue.get("severity") not in {"error", "warning"} or check_type not in expected | BROAD_CHECKS:
        return False
    scene = plant.get("scene_id")
    if scorer.get() == LEGACY:
        if check_type in SUBJECT_SCOPED_CHECKS or check_type not in expected:
            return _broad_subject_match(issue, plant)
        return (plant["keyword"].lower() in issue.get("message", "").lower()
                or bool(scene and scene in issue.get("entity_ids", [])))
    return (
        adverse(issue)
        and matches_position(issue, scene_id=scene, chapter=plant.get("chapter_number"))
        and _matches_subject(issue, plant, use_typed_subject=check_type in expected)
    )


_CANONICAL_ATTRIBUTE = re.compile(
    r"^(?:book \d+ chapter \d+ scene \d+: )?'(?P<predicate>[^']+)' "
    r"conflicts with canonical value '(?P<canonical>[^']+)'$", re.I,
)
_ATTRIBUTE_PROSE = re.compile(
    r"^'(?P<observed>[^']+)'(?:: (?P<quote>.*?))?\)(?: \(bytes \d+\.\.\d+\))?$", re.S,
)
_HAND_ACTION = (
    r"(?:writ(?:e|es|ing)|wrote|rais(?:e|es|ed|ing)|hold(?:s|ing)?|held|wav(?:e|es|ed|ing)|us(?:e|es|ed|ing))"
)
_WORD = r"[^\W\d_]+"
# Modifiers occupy grammatical slots. An arbitrary gap can hide a different
# subject, and a negative or uncertain adverb cannot establish the observation.
_ADVERB = (
    rf"(?:(?!(?:barely|hardly|scarcely|allegedly|apparently|possibly|presumably|probably|"
    rf"seemingly|supposedly)\b){_WORD}ly|already|always|ever|often|once|sometimes|still|then)\b"
)
_ADVERB_LIST = rf"{_ADVERB}(?:\s+(?:and\s+)?{_ADVERB})*"
_ADVERBS = rf"(?:{_ADVERB_LIST}\s+)?"
_CONDITIONAL = r"(?:(?:even|only)\s+)?(?:if|unless)\b"
_ASSERTED_GAP = rf"(?!\s*{_CONDITIONAL})"
_BEFORE_VERB = (
    rf"(?:\s+|,{_ASSERTED_GAP}\s+[^,;.!?\n]+,\s+"
    rf"|\s+\({_ASSERTED_GAP}[^();.!?\n]+\)\s+){_ADVERBS}"
)
_NOUN_MODIFIERS = (
    rf"(?:(?!(?:a|an|the|and|or|of|on|with|over|by|from|to|as|without|no|not|never|"
    rf"my|your|his|her|its|our|their)\b){_WORD}(?:-{_WORD})*\s+)*"
)
_SENTENCE_BOUNDARY = re.compile(r"(?<=[.!?;])\s+|\n+")
_NONASSERTED_CLAUSE = re.compile(r"\b(?:if|unless|whether|lest)\b", re.I)
_CLAUSE_OPENING = r"[\s\"'“‘]*"
_SPATIAL_RELATION = r"(?:above|at|behind|beneath|beside|by|near|outside|under)"
# Containment and medium phrases can place an event in a different narrative
# frame. The preposition alone cannot establish that the quote is on-page.
_FRAME_PREPOSITION = r"(?:in|inside|on|within)"
_NOMINAL_WORD = rf"{_WORD}(?:-{_WORD})*"
_DETERMINER = r"(?:a|an|the|my|your|his|her|its|our|their)"
_NOMINAL = rf"(?:(?:{_DETERMINER}|this|that)\s+)?{_NOMINAL_WORD}"
_LOCATIVE = rf"{_SPATIAL_RELATION}\s+{_NOMINAL}"
_FRONTED_CONTEXT = (
    rf"(?:{_SPATIAL_RELATION}|{_FRAME_PREPOSITION}|as\s+for|after|before|during|for|with)"
    rf"\s+[^,;.!?\n]+,\s*"
)
_UNCONDITIONAL_CONTRAST = r"(?:regardless|irrespective)\s+of\s+[^,;.!?\n]+,\s*"
_CONTRAST_PREFIX = re.compile(_UNCONDITIONAL_CONTRAST, re.I)
_LEADING_CONTEXTS = rf"{_CLAUSE_OPENING}(?:{_FRONTED_CONTEXT}|{_UNCONDITIONAL_CONTRAST})*"
_LEADING_FRAME = re.compile(
    rf"{_CLAUSE_OPENING}(?:{_FRONTED_CONTEXT}|{_UNCONDITIONAL_CONTRAST})*?"
    rf"{_ADVERBS}{_FRAME_PREPOSITION}\b", re.I,
)
_FRAME_REFERENT = re.compile(
    rf"\s+(?:a|an|the|this|that)\s+(?P<referent>{_NOMINAL_WORD}[^,;.!?\n]*),", re.I,
)
_FRAME_ATTACHMENT = re.compile(rf"\s+(?:{_SPATIAL_RELATION}|{_FRAME_PREPOSITION}|of|with)\s+", re.I)
_LEADING_CONDITION = re.compile(rf"{_LEADING_CONTEXTS}(?:\(\s*)?{_CONDITIONAL}", re.I)
_ASSERTED_LEAD = re.compile(
    rf"{_CLAUSE_OPENING}(?:,\s*)?(?:{_UNCONDITIONAL_CONTRAST})?{_ADVERBS}"
    rf"(?:{_LOCATIVE},?\s+)?(?:\(\s*{_ADVERB_LIST}\s*\)\s+)?{_ADVERBS}", re.I,
)
_CONDITIONAL_OPENING = re.compile(rf"\s*{_CONDITIONAL}", re.I)
_MODAL = r"(?:can|could|may|might|must|shall|should|will|would)"
# These preterite modals do not double as nouns in a nominal appositive.
_PRETERITE_MODAL = r"(?:could|should|would)"
_COPULA = r"(?:am|are|is|was|were)"
_SUBJECT_DETERMINER = rf"(?:{_DETERMINER}|this|that|these|those)"
# Keep a determiner with its noun phrase so "their will" cannot supply a verb.
_DETERMINED_SUBJECT = rf"{_SUBJECT_DETERMINER}\s+(?:{_NOMINAL_WORD}\s+)*{_NOMINAL_WORD}"
_BARE_SUBJECT = rf"(?!{_DETERMINER}\b){_NOMINAL_WORD}"
_CLAUSE_SUBJECT = rf"(?:{_DETERMINED_SUBJECT}|{_BARE_SUBJECT})"
_AUXILIARY = rf"(?:{_COPULA}|do|does|did|has|have|had)"
_MODAL_PREDICATE = (
    rf"(?:(?-i:{_MODAL})\s+(?:be|do|have)\s+\S.*"
    rf"|{_PRETERITE_MODAL}\s+{_WORD}(?:\s+\S.*)?)"
)
_LEXICAL_OBJECT = rf"(?:{_SUBJECT_DETERMINER}|me|you|him|her|it|us|them)"
# A regular past form can stand alone or take an overt direct object.
# Its prepositional complement could also belong to a reduced relative.
_REGULAR_PAST = rf"{_ADVERBS}[^\W\d_]{{2,}}ed(?:\s+(?:{_ADVERB_LIST}|{_LEXICAL_OBJECT}\b.*))?"
_AUXILIARY_PREDICATE = rf"(?:{_AUXILIARY}(?:\s+\S.*)?|{_MODAL_PREDICATE})"
# A modal-shaped noun followed by a past participle can be an absolute
# phrase, leaving the conditional antecedent incomplete.
_LEXICAL_SUBJECT = (
    rf"(?:{_SUBJECT_DETERMINER}\s+(?:{_NOMINAL_WORD}\s+)*(?!{_MODAL}\b){_NOMINAL_WORD}"
    rf"|{_BARE_SUBJECT})"
)
_ANTECEDENT = re.compile(
    rf"(?:{_CLAUSE_SUBJECT}\s+{_AUXILIARY_PREDICATE}|{_LEXICAL_SUBJECT}\s+{_REGULAR_PAST})", re.I,
)
_CONSEQUENT = re.compile(
    rf"(?:then\s+)?(?:{_DETERMINED_SUBJECT}|(?!(?:that|which|who|whom|whose|where)\b){_BARE_SUBJECT})\s+"
    rf"(?:{_COPULA}\s+\S.*|{_MODAL_PREDICATE})", re.I,
)
_CONSEQUENT_QUESTION = re.compile(
    rf"(?:then\s+)?(?:(?:(?:how|what|when|where|who|why)\s+)?"
    rf"(?:{_MODAL}|{_AUXILIARY})\s+{_CLAUSE_SUBJECT}\s+\S.*"
    rf"|(?:who|what)\s+(?:{_AUXILIARY_PREDICATE}|{_REGULAR_PAST}))", re.I,
)
_DEPENDENT_SUPPLEMENT = re.compile(
    r"(?:after|although|as|because|before|despite|(?:even\s+)?though|in\s+spite\s+of|"
    r"since|while|with|without)\s+\S", re.I,
)
_COORDINATOR = r"(?:and|but|yet|so)"
_RESTRICTIVE_CONDITION = (
    rf"(?:(?:that|this|it)\s+(?:is|was)\s+)?(?:even\s+)?{_ADVERBS}only\s+(?:if|unless)\b"
)
_TRAILING_CONDITION = re.compile(
    rf"\s*(?:[,(]\s*)?(?:{_COORDINATOR}\s+)?(?:{_CONDITIONAL}|{_RESTRICTIVE_CONDITION})", re.I,
)
_CLAUSE_BOUNDARY = re.compile(
    rf",\s+(?P<coordinator>{_COORDINATOR})\b(?!\s+{_RESTRICTIVE_CONDITION})\s+", re.I,
)
_HEIGHT_NUMBERS = (
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
)


def _closed_parentheticals(text: str) -> Iterable[tuple[int, int]]:
    depth = start = 0
    for parenthesis in re.finditer(r"[()]", text):
        if parenthesis[0] == "(":
            if not depth:
                start = parenthesis.start()
            depth += 1
        elif depth:
            depth -= 1
            if not depth:
                yield start, parenthesis.end()


def _mask_closed_parentheticals(text: str) -> str:
    """Hide complete asides at their original offsets, retaining open scopes."""
    masked = list(text)
    for start, end in _closed_parentheticals(text):
        masked[start:end] = "\0" * (end - start)
    return "".join(masked)


def _mask_self_contained_conditions(text: str) -> str:
    """Hide a conditional aside only when its consequence also closes within it."""
    masked = list(text)
    for start, end in _closed_parentheticals(text):
        if opening := _CONDITIONAL_OPENING.match(text, start + 1, end - 1):
            contents = _mask_closed_parentheticals(text[opening.end():end - 1]).replace("\0", " ").rstrip()
            question = contents.endswith("?")
            parts = [part.strip() for part in contents.removesuffix("?").split(",")]
            # A dependent supplement can follow a complete question or
            # declarative. An unresolved final clause still belongs to the aside.
            while parts and _DEPENDENT_SUPPLEMENT.match(parts[-1]):
                parts.pop()
            if len(parts) < 2:
                continue
            consequence = parts.pop()
            recognizes_consequence = _CONSEQUENT_QUESTION if question else _CONSEQUENT
            if not recognizes_consequence.fullmatch(consequence):
                continue
            while len(parts) > 1 and _DEPENDENT_SUPPLEMENT.match(parts[-1]):
                parts.pop()
            # Paired commas can surround an interruption between the subject
            # and its predicate. Both are still required outside the insertion.
            if _ANTECEDENT.fullmatch(parts[0]) or (
                len(parts) >= 3 and _ANTECEDENT.fullmatch(f"{parts[0]} {parts[-1]}")
            ):
                masked[start:end] = " " * (end - start)
    return "".join(masked)


def _frame_exit(sentence: str, frame: re.Match[str]) -> re.Pattern[str] | None:
    """Recognize an explicit exit that refers back to the open frame."""
    if not (match := _FRAME_REFERENT.match(sentence, frame.end())):
        return None
    referent = match["referent"].strip()
    # Without a comma after the frame, an overt subject and predicate can
    # delimit its description. Leave unknown descriptions unresolved.
    for space in re.finditer(r"\s+", referent):
        if _ANTECEDENT.fullmatch(referent, space.end()):
            referent = referent[:space.start()]
            break
    nominal = _FRAME_ATTACHMENT.split(referent, maxsplit=1)[0]
    head = nominal.rsplit(maxsplit=1)[-1]
    references = dict.fromkeys((referent, nominal, head))
    description = "|".join(r"\s+".join(map(re.escape, reference.split())) for reference in references)
    return re.compile(rf"outside\s+(?:the|this|that)\s+(?:{description})\b,?\s+", re.I)


def _attribute_clauses(sentence: str) -> Iterable[tuple[str, bool]]:
    """Yield clauses outside the scope of a leading conditional or uncertain frame."""
    start = 0
    follows_qualified_clause = False
    frame = _LEADING_FRAME.match(sentence)
    exit_pattern = _frame_exit(sentence, frame) if frame else None
    conditional = bool(_LEADING_CONDITION.match(sentence))
    outside_asides = _mask_closed_parentheticals(sentence)
    for token in _CLAUSE_BOUNDARY.finditer(outside_asides):
        next_start = token.end()
        if frame:
            if not exit_pattern or not (exit_match := exit_pattern.match(sentence, next_start)):
                continue
            next_start = exit_match.end()
        # A leading condition encountered inside this frame cannot reach
        # beyond its explicit exit. Outside a frame it needs its own boundary.
        if conditional and not frame and (
            token["coordinator"].casefold() not in {"but", "yet"}
            or not _CONTRAST_PREFIX.match(sentence, next_start)
        ):
            continue
        end = token.start()
        if not conditional and not frame:
            yield sentence[start:end], follows_qualified_clause
        follows_qualified_clause |= (
            conditional or bool(frame) or bool(_NONASSERTED_CLAUSE.search(outside_asides, start, end))
        )
        start = next_start
        frame = _LEADING_FRAME.match(sentence, start)
        exit_pattern = _frame_exit(sentence, frame) if frame else None
        conditional = bool(_LEADING_CONDITION.match(sentence, start))
    if not conditional and not frame:
        yield sentence[start:], follows_qualified_clause


def _height_phrase(observed: str, keyword: str) -> str:
    if match := re.fullmatch(r"(\d{1,3}) in", observed):
        feet, inches = divmod(int(match[1]), 12)
        if 0 < feet < len(_HEIGHT_NUMBERS):
            foot = rf"(?:{feet}|{_HEIGHT_NUMBERS[feet]})\s+(?:feet|foot)"
            if inches:
                return rf"{foot}\s+(?:{inches}|{_HEIGHT_NUMBERS[inches]})"
            return rf"{foot}(?!\s+(?:\d+|{'|'.join(_HEIGHT_NUMBERS)})\b)"
    return re.escape(keyword) if not observed else ""


def _attributed_attribute(quote: str, predicate: str, canonical: str, observed: str,
                          plant: dict[str, Any]) -> bool:
    """Read the bounded claim forms in the held-out-2 attribute diagnostics."""
    actor_tokens = plant["attribute_actor_tokens"]
    names = "|".join(re.escape(name) for name in actor_tokens if name not in {"I", "me", "my"})
    name = rf"(?<!\w)(?:{names})(?!\w)"
    actor = rf"(?:{name}|\bI\b)" if "I" in actor_tokens else name
    subject = rf"{actor}{_BEFORE_VERB}"
    owner = rf"(?:{name}['’]s|\bmy)" if "my" in actor_tokens else rf"{name}['’]s"
    # Require the actor to be the speaker, the subject of the attribute claim,
    # or the owner of the body part. Keep the reported observation in that claim.
    if predicate == "handedness":
        side = observed or {"left": "right", "right": "left"}.get(canonical, "")
        if side not in {"left", "right"}:
            return False
        hand = rf"{_NOUN_MODIFIERS}{side}\s+hand\b(?![-‐‑]\w)"
        action = rf"{subject}{_HAND_ACTION}\s+{_ADVERBS}(?:(?:with|using)\s+)?"
        pronoun = "my" if "I" in actor_tokens else r"(?:his|her|their)"
        if reference := re.search(
            rf"{action}({pronoun})\s+{_NOUN_MODIFIERS}(?:left|right)\s+hand\b",
            plant.get("text", ""), re.I,
        ):
            pronoun = reference[1]
        patterns = (
            rf"{subject}(?:am|is|was)\s+{_ADVERBS}{side}[- ]handed\b",
            rf"{action}{pronoun}\s+{hand}",
            rf"{owner}\s+{hand}{_BEFORE_VERB}{_HAND_ACTION}\b",
        )
    elif predicate == "height":
        if not (height := _height_phrase(observed, plant["keyword"])):
            return False
        patterns = (rf"{subject}(?:is|was|stand|stands|stood)\s+{_ADVERBS}{height}\b",)
    elif predicate == "scar" and observed in {"", "unscarred"}:
        absence = rf"{_BEFORE_VERB}(?:had\s+{_ADVERBS}never\s+existed|(?:is|was)\s+{_ADVERBS}gone)\b"
        patterns = (
            rf"{owner}\s+{_NOUN_MODIFIERS}scar{absence}",
            rf"\b(?:the|a)\s+{_NOUN_MODIFIERS}scar\s+(?:over|on)\s+{owner}\s+"
            rf"{_NOUN_MODIFIERS}(?:brow|forearm){absence}",
        )
    elif predicate == "sight" and observed in {"", "sighted"}:
        patterns = (rf"{subject}(?:saw|sees|can\s+{_ADVERBS}see)\b",)
    else:
        return False
    # A recovered clause still needs a direct asserted subject.
    return any(
        (not needs_direct_assertion or _ASSERTED_LEAD.fullmatch(clause, 0, match.start()))
        and not _NONASSERTED_CLAUSE.search(_mask_closed_parentheticals(clause[:match.start()]))
        and not _TRAILING_CONDITION.match(clause, match.end())
        for sentence in _SENTENCE_BOUNDARY.split(_mask_self_contained_conditions(quote))
        if not sentence.rstrip("\"'”’").endswith("?")
        for clause, needs_direct_assertion in _attribute_clauses(sentence)
        for pattern in patterns
        for match in re.finditer(pattern, clause, re.I)
    )


def _matches_attribute_diagnostic(issue: dict[str, Any], plant: dict[str, Any],
                                  identified_actor: bool) -> bool:
    diagnostic, prose = split_finding_message(issue)
    claim = _CANONICAL_ATTRIBUTE.fullmatch(diagnostic)
    if not claim:
        return False
    predicate = claim["predicate"].casefold()
    canonical = claim["canonical"].casefold()
    value = plant.get("attribute_canonical_values", {}).get(predicate)
    if predicate not in plant.get("evidence", []) or (value is not None and value.casefold() != canonical):
        return False
    if identified_actor:
        return True
    reported = _ATTRIBUTE_PROSE.fullmatch(prose)
    observed = reported["observed"].casefold() if reported else ""
    evidence = issue.get("evidence") or {}
    quote = evidence.get("exact_quote") or (reported["quote"] if reported else "")
    return bool(quote and _attributed_attribute(quote, predicate, canonical, observed, plant))


def _matches_subject(issue: dict[str, Any], plant: dict[str, Any], *,
                     use_typed_subject: bool) -> bool:
    keyword = plant.get("keyword", "")
    tokens = [keyword, *plant.get("evidence", [])]
    is_attribute = plant["type"] == "character_attribute"
    if use_typed_subject:
        entity_ids = issue.get("entity_ids", [])
        identified_subject = False
        if subject_id := plant.get("subject_id"):
            prefix = subject_id.split(":", 1)[0] + ":"
            subjects = [i for i in entity_ids if i.startswith(prefix)]
            if subjects and subject_id not in subjects:
                return False
            identified_subject = bool(subjects)
        if is_attribute:
            expected_facts = plant.get("attribute_fact_ids", ())
            facts = [i for i in entity_ids if i.startswith("canonical_fact:")]
            if expected_facts and facts:
                return any(fact in expected_facts for fact in facts)
            if issue.get("check_type") == "canonical_fact_prose_drift":
                if plant.get("attribute_actor_tokens"):
                    return _matches_attribute_diagnostic(issue, plant, identified_subject)
                if not identified_subject:
                    _, prose = split_finding_message(issue)
                    evidence = issue.get("evidence") or {}
                    if facts or evidence.get("exact_quote") or prose.partition("': ")[2]:
                        return matches_subject(issue, [keyword])
        elif identified_subject:
            return True
        if token := plant.get("subject_token"):
            tokens.append(token)
    return matches_subject(issue, tokens)


def _score(issues: Iterable[dict[str, Any]], plants: Iterable[dict[str, Any]]) -> dict[str, Any]:
    issue_list = list(issues)
    plant_list = list(plants)
    per_type: dict[str, dict[str, int]] = {
        kind: {"planted": 0, "localized": 0, "type_present": 0}
        for kind in EXPECTED_CHECKS
    }
    assigned = assign_findings(issue_list, plant_list, _localizes)
    cases = []
    for plant, matching in zip(plant_list, assigned, strict=True):
        kind = plant["type"]
        per_type[kind]["planted"] += 1
        expected = EXPECTED_CHECKS[kind]
        localized = bool(matching)
        type_present = False
        for issue in issue_list:
            if issue.get("severity") not in {"error", "warning"}:
                continue
            check_type = issue.get("check_type")
            if check_type not in expected:
                continue
            if scorer.get() == LEGACY:
                if check_type in SUBJECT_SCOPED_CHECKS and not _broad_subject_match(issue, plant):
                    continue
            elif not adverse(issue) or (
                check_type in SUBJECT_SCOPED_CHECKS and not _localizes(issue, plant)
            ):
                continue
            type_present = True
            break
        per_type[kind]["localized"] += int(localized)
        per_type[kind]["type_present"] += int(type_present)
        cases.append({
            "contradiction_id": plant.get("contradiction_id"),
            "contradiction_type": kind,
            "chapter_number": plant.get("chapter_number"),
            "detected": localized,
            "matched_check_types": sorted({row["check_type"] for row in matching}),
            "matched_messages": [row.get("message", "") for row in matching],
        })
    relevant_issues = [
        issue
        for issue in issue_list
        if issue.get("check_type") in ALL_CHECK_TYPES
        and issue.get("severity") in {"error", "warning"}
    ]
    info_issues = [
        issue
        for issue in issue_list
        if issue.get("check_type") in ALL_CHECK_TYPES
        and issue.get("severity") not in {"error", "warning"}
    ]
    return {
        "per_type": per_type,
        "planted": len(plant_list),
        "localized_detected": sum(values["localized"] for values in per_type.values()),
        "type_detected": sum(values["type_present"] for values in per_type.values()),
        "control_false_positive_count": len(relevant_issues) if not plant_list else 0,
        "control_info_count": len(info_issues) if not plant_list else 0,
        "unlocated_quantity_findings": unlocated_quantity_findings(issue_list),
        "contradictions": cases,
        "issues": [
            {
                "check_type": issue.get("check_type"),
                "severity": issue.get("severity"),
                "message": issue.get("message"),
                "entity_ids": issue.get("entity_ids", []),
            }
            for issue in relevant_issues
        ],
    }


def _aggregate_scores(
    manuscript_scores: list[dict[str, Any]],
    control_scores: list[dict[str, Any]],
    manuscript_meta: list[dict[str, Any]],
) -> dict[str, Any]:
    per_type: dict[str, dict[str, int]] = {
        kind: {"planted": 0, "localized": 0, "type_present": 0}
        for kind in EXPECTED_CHECKS
    }
    for score in manuscript_scores:
        for kind, values in score["per_type"].items():
            per_type[kind]["planted"] += values["planted"]
            per_type[kind]["localized"] += values["localized"]
            per_type[kind]["type_present"] += values["type_present"]
    total = sum(values["planted"] for values in per_type.values())
    localized = sum(values["localized"] for values in per_type.values())
    type_level = sum(values["type_present"] for values in per_type.values())
    control_issues = [issue for score in control_scores for issue in score["issues"]]
    control_info = sum(score["control_info_count"] for score in control_scores)
    return {
        "corpus": "held-out-2",
        "description": "Two independently authored 15-chapter manuscripts; 4 planted contradictions per public category per manuscript; clean twin controls.",
        "manuscripts": manuscript_meta,
        "per_type": {
            kind: {
                **values,
                "localized_recall": round(values["localized"] / values["planted"], 4)
                if values["planted"]
                else 0.0,
                "type_level_recall": round(values["type_present"] / values["planted"], 4)
                if values["planted"]
                else 0.0,
            }
            for kind, values in per_type.items()
        },
        "planted_total": total,
        "localized_detected": localized,
        "type_level_detected": type_level,
        "overall_localized_recall": round(localized / total, 4) if total else 0.0,
        "overall_type_level_recall": round(type_level / total, 4) if total else 0.0,
        "unlocated_quantity_findings": sum(score["unlocated_quantity_findings"]
                                           for score in manuscript_scores),
        "control_false_positive_count": len(control_issues),
        "control_info_count": control_info,
        "control_false_positives": [
            {
                "check_type": issue.get("check_type"),
                "severity": issue.get("severity"),
                "message": issue.get("message"),
            }
            for issue in control_issues
        ],
    }


def run_held_out_2_benchmark(
    *,
    binary: Path,
    deep_check: bool = False,
    agent_config: Path | None = None,
) -> dict[str, Any]:
    if deep_check:
        raise RuntimeError("held-out-2 currently runs the deterministic check surface only")
    manuscript_scores: list[dict[str, Any]] = []
    control_scores: list[dict[str, Any]] = []
    manuscript_meta: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="spindle-held-out-2-") as temp:
        root = Path(temp)
        for spec in MANUSCRIPTS:
            for planted in (True, False):
                data_dir = root / f"{spec['name']}-{'planted' if planted else 'control'}"
                data_dir.mkdir()
                client = McpClient(binary, data_dir, agent_config=agent_config)
                try:
                    result = _build_manuscript(client, spec, planted=planted)
                finally:
                    client.close()
                score = _score(result["issues"], result["plants"])
                if planted:
                    manuscript_scores.append(score)
                    manuscript_meta.append(
                        {
                            "name": spec["name"],
                            "genre": spec["genre"],
                            "voice": spec["voice"],
                            "planted": score["planted"],
                            "localized_detected": score["localized_detected"],
                            "type_detected": score["type_detected"],
                            "unlocated_quantity_findings": score["unlocated_quantity_findings"],
                            "contradictions": score["contradictions"],
                            "per_type": score["per_type"],
                            "issues": score["issues"],
                        }
                    )
                else:
                    control_scores.append(score)
    return _aggregate_scores(manuscript_scores, control_scores, manuscript_meta)


def held_out_2_self_test() -> None:
    """Offline corpus invariants; never starts the MCP server."""
    assert len(MANUSCRIPTS) >= 2
    total_per_type: dict[str, int] = {kind: 0 for kind in EXPECTED_CHECKS}
    for spec in MANUSCRIPTS:
        assert len(spec["chapters"]) >= 15, spec["name"]
        assert all(chapter["plants"] for chapter in spec["chapters"][1:]), spec["name"]
        counts: dict[str, int] = {kind: 0 for kind in EXPECTED_CHECKS}
        for chapter in spec["chapters"]:
            for plant in chapter["plants"]:
                assert plant["keyword"]
                assert plant["text"]
                assert plant["type"] in EXPECTED_CHECKS
                assert plant["text"] not in chapter["base"]
                counts[plant["type"]] += 1
                total_per_type[plant["type"]] += 1
        assert counts == {kind: 4 for kind in EXPECTED_CHECKS}, (spec["name"], counts)
    assert total_per_type == {kind: 8 for kind in EXPECTED_CHECKS}, total_per_type

    # Info-only rule mentions are not contradiction credit.
    info = _score(
        [
            {
                "check_type": "world_rule_semantic_drift",
                "severity": "info",
                "message": "scene references world rule 'x' (no violation context detected)",
                "entity_ids": [],
            }
        ],
        [{"type": "world_rule_cost_violation", "keyword": "without a token", "scene_id": "scene:1"}],
    )
    assert info["localized_detected"] == 0
    assert info["type_detected"] == 0

    # Sharing a scene is not category evidence for a broad check.
    shared_scene = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "the scar does not match the character record",
                "entity_ids": ["scene:shared"],
            }
        ],
        [
            {"type": "character_attribute", "keyword": "scar", "scene_id": "scene:shared"},
            {"type": "world_rule_cost_violation", "keyword": "without a token", "scene_id": "scene:shared"},
        ],
    )
    assert shared_scene["per_type"]["character_attribute"]["localized"] == 1
    assert shared_scene["per_type"]["world_rule_cost_violation"]["localized"] == 0

    exact_wrong_scene = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "canonical key conflicts: scar had never existed",
                "entity_ids": ["scene:other"],
            }
        ],
        [
            {
                "type": "character_attribute",
                "keyword": "scar had never existed",
                "scene_id": "scene:shared",
                "evidence": ["scar"],
            }
        ],
    )
    assert exact_wrong_scene["per_type"]["character_attribute"]["localized"] == 0
    assert exact_wrong_scene["per_type"]["character_attribute"]["type_present"] == 0

    wrong_attribute = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "canonical height differs for Rook",
                "entity_ids": ["scene:rook"],
            }
        ],
        [
            {
                "type": "character_attribute",
                "keyword": "Rook saw",
                "scene_id": "scene:rook",
                "evidence": ["sight", "vision", "blind"],
            }
        ],
    )
    assert wrong_attribute["per_type"]["character_attribute"]["localized"] == 0
    assert wrong_attribute["per_type"]["character_attribute"]["type_present"] == 0

    # The existing warning-level world-rule check is the actual contract today;
    # a warning at the planted scene counts, while the info-only variant above
    # does not.
    world_warning = _score(
        [
            {
                "check_type": "world_rule_semantic_drift",
                "severity": "warning",
                "message": "scene likely violates world rule 'Tide gate cost'",
                "entity_ids": ["scene:rule"],
            }
        ],
        [
            {
                "type": "world_rule_cost_violation",
                "keyword": "without a token",
                "scene_id": "scene:rule",
                "evidence": ["tide gate cost"],
            }
        ],
    )
    assert world_warning["per_type"]["world_rule_cost_violation"]["localized"] == 1
    assert world_warning["per_type"]["world_rule_cost_violation"]["type_present"] == 1

    # Broad credit is subject-scoped: same scene but a different attribute (or
    # a different scene with the right token) must not count.
    unrelated_scene = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "canonical height differs from the record",
                "entity_ids": ["scene:shared"],
            }
        ],
        [
            {
                "type": "character_attribute",
                "keyword": "scar had never existed",
                "scene_id": "scene:shared",
            }
        ],
    )
    assert unrelated_scene["per_type"]["character_attribute"]["localized"] == 0
    assert unrelated_scene["per_type"]["character_attribute"]["type_present"] == 0

    wrong_scene = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "canonical scar differs from the record",
                "entity_ids": ["scene:other"],
            }
        ],
        [
            {
                "type": "character_attribute",
                "keyword": "scar had never existed",
                "scene_id": "scene:shared",
            }
        ],
    )
    assert wrong_scene["per_type"]["character_attribute"]["localized"] == 0
    assert wrong_scene["per_type"]["character_attribute"]["type_present"] == 0

    subject_scene = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "canonical key 'scar' conflicts with the left-brow value",
                "entity_ids": ["scene:shared"],
            }
        ],
        [
            {
                "type": "character_attribute",
                "keyword": "burn scar",
                "scene_id": "scene:shared",
                "evidence": ["scar"],
            }
        ],
    )
    assert subject_scene["per_type"]["character_attribute"]["localized"] == 1
    assert subject_scene["per_type"]["character_attribute"]["type_present"] == 1

    # A broad check with evidence can localize, but still cannot stand in for
    # the category-specific type-present lane.
    broad_positive = _score(
        [
            {
                "check_type": "canonical_fact_prose_drift",
                "severity": "warning",
                "message": "Cress appears after the recorded death",
                "entity_ids": ["scene:1"],
            }
        ],
        [{"type": "dead_character_acting", "keyword": "Cress", "scene_id": "scene:1"}],
    )
    assert broad_positive["per_type"]["dead_character_acting"]["localized"] == 1
    assert broad_positive["per_type"]["dead_character_acting"]["type_present"] == 0

    # A broad attribute warning cannot credit a death, knowledge, or cost plant.
    broad = _score(
        [
            {
                "check_type": "character_consistency",
                "severity": "warning",
                "message": "character texture is thin",
                "entity_ids": [],
            }
        ],
        [
            {"type": "dead_character_acting", "keyword": "Nia", "scene_id": "scene:1"},
            {"type": "knowledge_leak_before_learned", "keyword": "sabotage", "scene_id": "scene:1"},
            {"type": "world_rule_cost_violation", "keyword": "relay", "scene_id": "scene:1"},
        ],
    )
    for kind in (
        "dead_character_acting",
        "knowledge_leak_before_learned",
        "world_rule_cost_violation",
    ):
        assert broad["per_type"][kind]["localized"] == 0
        assert broad["per_type"][kind]["type_present"] == 0

    # Aggregation keeps manuscript identity: one finding in one manuscript
    # cannot credit another manuscript's plants.
    empty = {kind: {"planted": 4, "localized": 0, "type_present": 0} for kind in EXPECTED_CHECKS}
    found = {kind: dict(values) for kind, values in empty.items()}
    found["dead_character_acting"]["type_present"] = 1
    aggregate = _aggregate_scores(
        [
            {"per_type": found, "issues": [], "unlocated_quantity_findings": 0},
            {"per_type": empty, "issues": [], "unlocated_quantity_findings": 0},
        ],
        [],
        [],
    )
    assert aggregate["per_type"]["dead_character_acting"]["planted"] == 8
    assert aggregate["per_type"]["dead_character_acting"]["type_present"] == 1
