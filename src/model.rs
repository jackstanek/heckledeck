use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub length: usize,
    pub difficulty: Difficulty,
    pub spice: Spice,
    pub theme: Theme,
    pub presenter_name: String,
    pub record_audio: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            length: 8,
            difficulty: Difficulty::Medium,
            spice: Spice::Medium,
            theme: Theme::Consulting,
            presenter_name: String::new(),
            record_audio: false,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Difficulty {
    Easy,
    #[default]
    Medium,
    Hard,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Spice {
    Mild,
    #[default]
    Medium,
    Spicy,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Consulting,
    Startup,
    Academic,
    Government,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct Seed {
    pub noun: String,
    pub domain: String,
    pub framing: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct TopicText {
    pub title: String,
    pub subtitle: String,
    pub presenter_role: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Topic {
    #[serde(flatten)]
    pub text: TopicText,
    pub seed: Seed,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TranscriptSegment {
    pub id: u64,
    pub t_start_ms: u64,
    pub t_end_ms: u64,
    pub text: String,
    pub slide_index: usize,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Assertion,
    Promise,
    Entity,
    Number,
    Throwaway,
    Definition,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct NewClaim {
    pub kind: ClaimKind,
    pub text: String,
    pub quote: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Claim {
    pub id: u64,
    #[serde(flatten)]
    pub content: NewClaim,
    pub segment: u64,
    pub used_by: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Setup {
    pub id: u64,
    pub description: String,
    pub planted_on: usize,
    pub pay_off_after: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct NewSetup {
    pub description: String,
    pub slides_until_payoff: usize,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Trap {
    Gift,
    HoldToWord,
    PromoteThrowaway,
    DataBetrayal,
    OutOfContext,
    Escalate,
    Callback,
    AudienceQ,
    Reversal,
    Define,
    Conclusion,
}

impl Trap {
    pub fn claim_kind(self) -> Option<ClaimKind> {
        match self {
            Self::HoldToWord => Some(ClaimKind::Promise),
            Self::PromoteThrowaway => Some(ClaimKind::Throwaway),
            _ => None,
        }
    }

    pub fn direction(self) -> &'static str {
        match self {
            Self::Gift => "An easy, topic-aware prompt the presenter can riff on.",
            Self::HoldToWord => "Deliver on a promise but get one element hilariously wrong.",
            Self::PromoteThrowaway => "Promote a throwaway aside to the main subject.",
            Self::DataBetrayal => "Make a fake chart that delightfully contradicts a claim.",
            Self::OutOfContext => {
                "Use a targeted claim's exact quote with an absurd expert attribution."
            }
            Self::Escalate => {
                "Raise the stakes of a recent thread with a specific absurd consequence."
            }
            Self::Callback => "Bring back one eligible setup in a new, relevant way.",
            Self::AudienceQ => "An affectionate but pointed question from a fake audience member.",
            Self::Reversal => {
                "Earnestly undercut the premise of the talk, leaving a way to recover."
            }
            Self::Define => "Demand a definition of a specific term the deck or presenter coined.",
            Self::Conclusion => {
                "Three short bullets asking the presenter to reconcile the specified anchors."
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct Slide {
    pub title: String,
    pub body: SlideBody,
    pub trap: Trap,
    #[serde(default)]
    pub targets: Vec<u64>,
    pub pays_off: Option<u64>,
    #[serde(default)]
    pub plants: Vec<NewSetup>,
    pub footnote: Option<String>,
}

impl Slide {
    pub fn new(title: impl Into<String>, body: SlideBody, trap: Trap) -> Self {
        Self {
            title: title.into(),
            body,
            trap,
            targets: Vec::new(),
            pays_off: None,
            plants: Vec::new(),
            footnote: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "layout", rename_all = "snake_case")]
pub enum SlideBody {
    Bullets {
        bullets: Vec<String>,
    },
    Chart {
        chart: ChartSpec,
        caption: Option<String>,
    },
    PullQuote {
        quote: String,
        attribution: String,
    },
    BigStatement {
        text: String,
    },
    TwoColumn {
        left_heading: String,
        left: Vec<String>,
        right_heading: String,
        right: Vec<String>,
    },
    AudienceQ {
        question: String,
        asker: String,
    },
    Agenda {
        items: Vec<String>,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ChartSpec {
    pub kind: ChartKind,
    pub x_label: String,
    pub y_label: String,
    pub points: Vec<DataPoint>,
    pub annotation: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Bar,
    Line,
    Scatter,
    Pie,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct DataPoint {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Title,
    Content,
    Audience,
    Closing,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ShownSlide {
    pub index: usize,
    pub stage: Stage,
    pub shown_at_ms: u64,
    pub staleness_ms: Option<u64>,
    pub fallback: bool,
    pub slide: Slide,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Metrics {
    pub attempts: usize,
    pub invalid_attempts: usize,
    pub failed_attempts: usize,
    pub discarded_candidates: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_api_cost_usd: Option<f64>,
    pub click_to_display_ms: Vec<ClickLatency>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClickLatency {
    pub slide_index: usize,
    pub ms: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Deck {
    pub id: String,
    pub topic: Topic,
    pub settings: Settings,
    pub slides: Vec<ShownSlide>,
    pub transcript: Vec<TranscriptSegment>,
    pub claims: Vec<Claim>,
    pub open_setups: Vec<Setup>,
    pub trap_history: Vec<Trap>,
    pub ended_at_ms: Option<u64>,
    #[serde(default)]
    pub metrics: Metrics,
    #[serde(default)]
    pub laughs: Vec<usize>,
}
