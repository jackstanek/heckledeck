use rand::seq::IndexedRandom;
use serde::Serialize;

use crate::{
    model::*,
    safety::{slide_text_allowed, transcript_for_model},
};

pub fn seed() -> Seed {
    let mut rng = rand::rng();
    let nouns = [
        "Escalators",
        "Soup",
        "Doormats",
        "Pigeons",
        "Ice Cubes",
        "Coat Hangers",
        "Receipts",
        "Garden Hoses",
        "Lunchboxes",
        "Pencil Sharpeners",
        "Croutons",
        "Laundry Baskets",
        "Parking Cones",
        "Muffin Tins",
        "Folding Chairs",
        "Sticky Notes",
        "Egg Timers",
        "Doorbells",
    ];
    let domains = [
        "Maritime Law",
        "Venture Capital",
        "Thermodynamics",
        "Medieval Law",
        "Geopolitics",
        "Disaster Recovery",
        "Central Banking",
        "Space Diplomacy",
        "Public Transit",
        "Historical Preservation",
        "Ecology",
        "Constitutional Law",
    ];
    let framings = [
        "Quarterly Report",
        "Thesis Defense",
        "Safety Briefing",
        "Product Launch",
        "Emergency Briefing",
        "Policy Summit",
        "Investor Day",
        "Keynote",
        "Audit Findings",
    ];
    Seed {
        noun: nouns.choose(&mut rng).unwrap().to_string(),
        domain: domains.choose(&mut rng).unwrap().to_string(),
        framing: framings.choose(&mut rng).unwrap().to_string(),
    }
}

pub fn phase(index: usize, length: usize) -> &'static str {
    match index {
        n if n >= length => "finale",
        1..=2 => "opening",
        3..=4 => "rising",
        _ => "chaos",
    }
}

pub fn choose_trap(deck: &Deck, index: usize, reserve_audience: bool) -> Trap {
    use Trap::*;
    if index == deck.settings.length {
        return Conclusion;
    }
    let mut rng = rand::rng();
    if index > deck.settings.length {
        return AudienceQ;
    }
    let hard_limit = if deck.settings.difficulty == Difficulty::Easy {
        2
    } else {
        3
    };
    let history = &deck.trap_history;
    if history
        .iter()
        .rev()
        .take_while(|&&trap| trap != Gift)
        .count()
        >= hard_limit
    {
        return Gift;
    }
    let (gift_factor, hard_factor) = match deck.settings.difficulty {
        Difficulty::Easy => (3, 1),
        Difficulty::Medium => (2, 2),
        Difficulty::Hard => (1, 3),
    };
    let weights = match phase(index, deck.settings.length) {
        "opening" => [5, 1, 2, 1, 0, 0, 0, 0, 0],
        "rising" => [2, 3, 3, 2, 1, 2, 1, 0, 1],
        _ => [1, 3, 2, 3, 2, 3, 3, 1, 2],
    };
    let traps = [
        Gift,
        HoldToWord,
        PromoteThrowaway,
        DataBetrayal,
        OutOfContext,
        Escalate,
        Callback,
        AudienceQ,
        Define,
        Reversal,
    ];
    let mut weights = weights
        .into_iter()
        .chain([if index + 1 == deck.settings.length {
            1
        } else {
            0
        }]);
    let mut choices = Vec::new();
    for trap in traps {
        let weight = weights.next().unwrap();
        if weight == 0 || history.last() == Some(&trap) {
            continue;
        }
        let eligible = match trap {
            HoldToWord | PromoteThrowaway => deck
                .claims
                .iter()
                .any(|c| Some(c.content.kind) == trap.claim_kind()),
            DataBetrayal | OutOfContext => !deck.claims.is_empty(),
            Callback => deck.open_setups.iter().any(|s| s.pay_off_after <= index),
            AudienceQ => !reserve_audience && !history.contains(&trap),
            Reversal => !history.contains(&trap),
            _ => true,
        };
        if eligible {
            let factor = match trap {
                Gift => gift_factor,
                HoldToWord | Escalate | Define => hard_factor,
                _ => 2,
            };
            choices.extend(std::iter::repeat_n(trap, weight * factor));
        }
    }
    choices
        .choose(&mut rng)
        .copied()
        .unwrap_or(if history.last() == Some(&Gift) {
            Define
        } else {
            Gift
        })
}

pub fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        text.chars().take(max - 1).chain(['…']).collect()
    }
}

pub fn agenda(topic: &Topic) -> Slide {
    let committee = format!("The emergency {} committee", topic.seed.noun.to_lowercase());
    let mut slide = Slide::new(
        "Today’s Agenda",
        SlideBody::Agenda {
            items: vec![
                format!(
                    "Why {} are suddenly on the agenda",
                    topic.seed.noun.to_lowercase()
                ),
                format!(
                    "What {} has to say about it",
                    topic.seed.domain.to_lowercase()
                ),
                format!("{committee}: a decision we can no longer put off")
                    .chars()
                    .take(80)
                    .collect(),
            ],
        },
        Trap::Gift,
    );
    slide.plants.push(NewSetup {
        description: committee,
        slides_until_payoff: 3,
    });
    slide
}

pub fn gift(topic: &Topic, variant: usize) -> Slide {
    let noun = topic.seed.noun.to_lowercase();
    let (title, bullets) = match variant % 4 {
        0 => (
            "Key Stakeholders",
            vec![
                format!("The office that first noticed the {noun}"),
                "The committee that would prefer not to know".into(),
                "The people still waiting for a receipt".into(),
            ],
        ),
        1 => (
            "Lessons Learned",
            vec![
                format!("Never order {noun} in bulk"),
                "Name the working group after the problem".into(),
                "Always budget for a second meeting".into(),
            ],
        ),
        2 => (
            "Risks and Mitigations",
            vec![
                format!("Unscheduled contact with {noun}"),
                "Loss of plausible deniability".into(),
                "A memo to be circulated in either event".into(),
            ],
        ),
        _ => (
            "Next Steps",
            vec![
                format!("Inventory the remaining {noun}"),
                "Identify one person who can sign for them".into(),
                "Reconvene after the paperwork has cooled".into(),
            ],
        ),
    };
    Slide::new(title, SlideBody::Bullets { bullets }, Trap::Gift)
}

#[derive(Debug, Clone, Serialize)]
pub struct Anchor {
    pub text: String,
    pub claim: Option<u64>,
}

pub fn anchors(deck: &Deck) -> Vec<Anchor> {
    let claim = |c: &Claim| {
        let short = c
            .content
            .text
            .split_whitespace()
            .take(6)
            .collect::<Vec<_>>()
            .join(" ");
        Anchor {
            text: clip(&short, 42),
            claim: Some(c.id),
        }
    };
    let setup = |s: &Setup| Anchor {
        text: clip(&s.description, 42),
        claim: None,
    };
    let previous = deck
        .slides
        .iter()
        .rev()
        .filter(|s| s.stage == Stage::Content || s.stage == Stage::Audience);
    let mut result: Vec<Anchor> = Vec::new();
    let candidates = deck
        .claims
        .iter()
        .rev()
        .take(2)
        .map(claim)
        .chain(deck.open_setups.iter().rev().take(1).map(setup))
        .chain(deck.claims.iter().rev().skip(2).map(claim))
        .chain(
            deck.transcript
                .iter()
                .rev()
                .filter(|s| !deck.claims.iter().any(|c| c.segment == s.id))
                .filter_map(|s| {
                    let safe = transcript_for_model(&s.text, deck.settings.spice)?;
                    let words = safe
                        .split_whitespace()
                        .take(6)
                        .collect::<Vec<_>>()
                        .join(" ");
                    (!words.contains("[redacted]")).then(|| Anchor {
                        text: clip(&words, 42),
                        claim: None,
                    })
                }),
        )
        .chain(previous.map(|s| Anchor {
            text: clip(&s.slide.title, 42),
            claim: None,
        }))
        .chain(
            [
                &deck.topic.seed.noun,
                &deck.topic.seed.domain,
                &deck.topic.seed.framing,
            ]
            .map(|text| Anchor {
                text: text.clone(),
                claim: None,
            }),
        );
    for anchor in candidates {
        if !result
            .iter()
            .any(|other| other.text.eq_ignore_ascii_case(&anchor.text))
        {
            result.push(anchor);
        }
        if result.len() == 3 {
            break;
        }
    }
    result
}

pub fn conclusion(anchors: &[Anchor]) -> Slide {
    let prompts = ["Reconcile", "Account for", "Tie it all back to"];
    let bullets = anchors
        .iter()
        .zip(prompts)
        .map(|(anchor, prompt)| format!("{prompt} “{}”", clip(&anchor.text, 60)))
        .collect();
    let mut slide = Slide::new(
        "Conclusion",
        SlideBody::Bullets { bullets },
        Trap::Conclusion,
    );
    slide.targets = anchors.iter().filter_map(|anchor| anchor.claim).collect();
    slide
}

pub fn audience(topic: &Topic) -> Slide {
    Slide::new(
        "A Question from the Floor",
        SlideBody::AudienceQ {
            question: format!(
                "Will the next briefing include a refund policy for {}?",
                topic.seed.noun.to_lowercase()
            ),
            asker: "Brenda, Row 3".into(),
        },
        Trap::AudienceQ,
    )
}

pub fn check_text(text: &str, max: usize, spice: Spice) -> Result<(), String> {
    if text.trim().is_empty() || text.chars().count() > max || text.chars().any(char::is_control) {
        return Err(format!("Text must have 1–{max} characters on one line"));
    }
    if !slide_text_allowed(text, spice) {
        return Err("Text did not pass the content check".into());
    }
    Ok(())
}

pub fn validate_slide(
    slide: &Slide,
    trap: Trap,
    spice: Spice,
    claims: &[Claim],
    setups: &[Setup],
    anchors: &[Anchor],
) -> Result<(), String> {
    let text = |value: &str, max| check_text(value, max, spice);
    let list = |items: &[String]| {
        if !(2..=5).contains(&items.len()) {
            return Err("A list needs 2–5 items".into());
        }
        items.iter().try_for_each(|item| text(item, 80))
    };
    if slide.trap != trap {
        return Err("Echo the chosen trap".into());
    }
    text(&slide.title, 60)?;
    let targets = slide
        .targets
        .iter()
        .map(|id| {
            claims
                .iter()
                .find(|claim| claim.id == *id)
                .ok_or("Target ID not in prompt")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if targets.len() > 4
        || targets
            .iter()
            .enumerate()
            .any(|(i, c)| targets[..i].iter().any(|other| other.id == c.id))
    {
        return Err("Use at most four distinct target IDs".into());
    }
    if let Some(kind) = trap.claim_kind()
        && !targets.iter().any(|claim| claim.content.kind == kind)
    {
        return Err("The trap needs a target of its required claim kind".into());
    }
    if let Some(id) = slide.pays_off
        && !setups.iter().any(|setup| setup.id == id)
    {
        return Err("Setup ID not eligible".into());
    }
    if trap == Trap::Callback && slide.pays_off.is_none() {
        return Err("Callback needs an eligible pays_off ID".into());
    }
    if slide.plants.len() > 2 {
        return Err("Plant at most two setups".into());
    }
    for setup in &slide.plants {
        text(&setup.description, 80)?;
        if !(2..=5).contains(&setup.slides_until_payoff) {
            return Err("Setups must mature in 2–5 slides".into());
        }
    }
    if let Some(footnote) = &slide.footnote {
        text(footnote, 110)?;
    }
    match &slide.body {
        SlideBody::Bullets { bullets } => list(bullets)?,
        SlideBody::Agenda { items } => list(items)?,
        SlideBody::BigStatement { text: statement } => text(statement, 140)?,
        SlideBody::PullQuote { quote, attribution } => {
            text(quote, 160)?;
            text(attribution, 60)?;
        }
        SlideBody::TwoColumn {
            left_heading,
            left,
            right_heading,
            right,
        } => {
            text(left_heading, 36)?;
            text(right_heading, 36)?;
            list(left)?;
            list(right)?;
        }
        SlideBody::AudienceQ { question, asker } => {
            text(question, 150)?;
            text(asker, 60)?;
        }
        SlideBody::Chart { chart, caption } => {
            text(&chart.x_label, 36)?;
            text(&chart.y_label, 36)?;
            if !(2..=12).contains(&chart.points.len()) {
                return Err("A chart needs 2–12 points".into());
            }
            for (i, point) in chart.points.iter().enumerate() {
                text(&point.label, 20)?;
                if !point.value.is_finite()
                    || point.value.abs() > 1e12
                    || chart.points[..i].iter().any(|p| p.label == point.label)
                    || (chart.kind == ChartKind::Pie && point.value <= 0.0)
                {
                    return Err(
                        "Chart needs unique labels and finite bounded values (positive for pie)"
                            .into(),
                    );
                }
            }
            if let Some(annotation) = &chart.annotation {
                text(annotation, 48)?;
            }
            if let Some(caption) = caption {
                text(caption, 100)?;
            }
        }
    }
    if trap == Trap::DataBetrayal
        && (!matches!(slide.body, SlideBody::Chart { .. }) || targets.is_empty())
    {
        return Err("Data betrayal needs a chart and a claim target".into());
    }
    if trap == Trap::OutOfContext
        && !matches!(&slide.body, SlideBody::PullQuote { quote, .. }
        if targets.iter().any(|c| c.content.quote == *quote))
    {
        return Err("Out of context needs an exact targeted pull quote".into());
    }
    if (trap == Trap::AudienceQ) != matches!(slide.body, SlideBody::AudienceQ { .. }) {
        return Err("Use the audience question layout exactly when the trap is audience_q".into());
    }
    if trap == Trap::Conclusion
        && (slide.title != "Conclusion"
            || !matches!(&slide.body,
                SlideBody::Bullets { bullets } if bullets.len() == 3 && bullets.iter().zip(anchors)
                    .all(|(bullet, anchor)| bullet.to_lowercase().contains(&anchor.text.to_lowercase()))
            ))
    {
        return Err(
            "Conclusion needs exactly three bullets containing the corresponding anchors".into(),
        );
    }
    Ok(())
}
