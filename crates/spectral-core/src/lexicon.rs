//! Deterministic, zero-LLM, zero-neural morphological and concept-lattice
//! query expansion for Spectral Harmony.
//!
//! Two explicitly separated, fully auditable bridge tiers:
//! 1. [`ExpansionKind::Morphology`]: bidirectional irregular English inflection
//!    and exact-synonym groups that Porter stemming cannot unify (e.g.
//!    `went <-> go`, `bought <-> buy`, `children <-> child/kids`,
//!    `competition <-> contest`).
//! 2. [`ExpansionKind::Concept`]: strictly directional hypernym-to-instance
//!    concept frames (e.g. `pet -> dog/cat/puppy`, `career -> counseling/nurse/
//!    engineer`, `hobby -> painting/pottery/hiking`). Directionality prevents
//!    specific queries (`dog`) from expanding laterally into unrelated siblings
//!    (`hamster`, `parrot`).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Whether a lexical bridge came from exact irregular morphology or a
/// directional hypernym/concept frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExpansionKind {
    /// Bidirectional irregular inflection or exact lexical equivalent.
    Morphology,
    /// Directional general-concept -> concrete-instance bridge.
    Concept,
}

/// One deterministic, auditable bridge term emitted for a query word.
#[derive(Debug, Clone, PartialEq)]
pub struct LexiconExpansion {
    /// The original lowercase word in the query that triggered this bridge.
    pub source_term: String,
    /// The English target word to look up (tokenized via the index's own
    /// stemmer so Porter forms always align identically).
    pub target_term: &'static str,
    pub kind: ExpansionKind,
    /// Base confidence multiplier in `(0.0, 1.0]`.
    pub weight: f64,
}

/// Bidirectional irregular English verb/noun morphology & tight equivalence
/// groups that Porter stemming does not unify.
const MORPHOLOGY_GROUPS: &[&[&str]] = &[
    // Irregular verbs
    &["go", "went", "gone", "going"],
    &["run", "ran", "running"],
    &["buy", "bought", "purchase", "purchased"],
    &["eat", "ate", "eaten", "eating"],
    &["take", "took", "taken"],
    &["give", "gave", "given"],
    &["make", "made"],
    &["meet", "met"],
    &["sell", "sold"],
    &["teach", "taught"],
    &["catch", "caught"],
    &["drive", "drove", "driven"],
    &["fly", "flew", "flown"],
    &["swim", "swam", "swum", "swimming"],
    &["sing", "sang", "sung"],
    &["write", "wrote", "written"],
    &["build", "built"],
    &["break", "broke", "broken"],
    &["choose", "chose", "chosen", "choice"],
    &["find", "found"],
    &["grow", "grew", "grown"],
    &["hear", "heard"],
    &["hold", "held"],
    &["keep", "kept"],
    &["know", "knew", "known"],
    &["leave", "left"],
    &["lose", "lost"],
    &["pay", "paid"],
    &["ride", "rode", "ridden"],
    &["say", "said"],
    &["see", "saw", "seen"],
    &["send", "sent"],
    &["sleep", "slept"],
    &["speak", "spoke", "spoken"],
    &["spend", "spent"],
    &["stand", "stood"],
    &["steal", "stole", "stolen"],
    &["tell", "told"],
    &["think", "thought"],
    &["wear", "wore", "worn"],
    &["win", "won", "winner"],
    &["wake", "woke", "woken"],
    &["begin", "began", "begun"],
    &["bring", "brought"],
    &["drink", "drank", "drunk"],
    &["draw", "drew", "drawn"],
    &["fall", "fell", "fallen"],
    &["feel", "felt"],
    &["fight", "fought"],
    &["forget", "forgot", "forgotten"],
    &["hide", "hid", "hidden"],
    &["lead", "led"],
    &["throw", "threw", "thrown"],
    &["understand", "understood"],
    // Irregular nouns & tight exact synonyms
    &["child", "children", "kid", "kids", "youth"],
    &["woman", "women"],
    &["man", "men"],
    &["person", "people"],
    &["foot", "feet"],
    &["tooth", "teeth"],
    &["mouse", "mice"],
    &["mother", "mom", "mama"],
    &["father", "dad", "papa"],
    &["grandmother", "grandma", "nana"],
    &["grandfather", "grandpa"],
    &["family", "fam"],
    &[
        "dog", "dogs", "doggie", "doggies", "puppy", "puppies", "canine",
    ],
    &["cat", "cats", "kitty", "kitten", "kittens", "feline"],
    &[
        "competition",
        "competitions",
        "contest",
        "contests",
        "tournament",
        "tournaments",
    ],
    &[
        "symbolize",
        "symbolizes",
        "symbolized",
        "represent",
        "represents",
        "signify",
        "stands",
    ],
    &["counselor", "counseling", "therapist", "therapy"],
    &["relocate", "relocated", "relocating", "moved", "moving"],
    &["automobile", "car", "vehicle"],
    &["vacation", "holiday", "trip", "getaway"],
    &["apartment", "flat", "condo"],
    &["physician", "doctor"],
    &["attorney", "lawyer"],
    &["salary", "wage", "paycheck", "income"],
    &[
        "photo",
        "photos",
        "picture",
        "pictures",
        "pic",
        "pics",
        "photograph",
    ],
    &["speech", "talk", "presentation", "lecture"],
];

/// Strictly directional general-concept -> concrete-instance frames.
/// Every pair is `(query_triggers, concrete_targets)`.
const CONCEPT_FRAMES: &[(&[&str], &[&str])] = &[
    // Pets & animals
    (
        &["pet", "pets", "animal", "animals"],
        &[
            "dog",
            "cat",
            "puppy",
            "kitten",
            "doggie",
            "rabbit",
            "bird",
            "fish",
            "horse",
            "hamster",
            "turtle",
            "furry",
            "shelter",
            "vet",
            "adopt",
            "pet-friendly",
        ],
    ),
    // Career, occupation, profession
    (
        &[
            "career",
            "job",
            "jobs",
            "profession",
            "occupation",
            "vocation",
            "field",
            "fields",
        ],
        &[
            "counseling",
            "counselor",
            "teacher",
            "teaching",
            "nurse",
            "nursing",
            "doctor",
            "engineer",
            "engineering",
            "lawyer",
            "manager",
            "designer",
            "developer",
            "photographer",
            "artist",
            "chef",
            "writer",
            "business",
            "studio",
            "store",
            "company",
            "clinic",
            "office",
            "intern",
            "promotion",
            "hired",
            "mental",
        ],
    ),
    // Relationship / marital status
    (
        &["relationship", "marital", "status", "dating", "romantic"],
        &[
            "single",
            "married",
            "marriage",
            "divorced",
            "partner",
            "boyfriend",
            "girlfriend",
            "husband",
            "wife",
            "fiance",
            "engaged",
            "wedding",
            "couple",
            "breakup",
            "parent",
        ],
    ),
    // Identity, community, advocacy, charity, causes
    (
        &[
            "identity",
            "identities",
            "community",
            "advocacy",
            "activism",
            "cause",
            "causes",
        ],
        &[
            "transgender",
            "lgbtq",
            "pride",
            "queer",
            "gay",
            "lesbian",
            "nonbinary",
            "mentorship",
            "mentor",
            "volunteer",
            "charity",
            "shelter",
            "homeless",
            "nonprofit",
            "awareness",
            "fundraiser",
            "activist",
            "parade",
            "march",
        ],
    ),
    // Hobbies, activities, pastimes, outdoor leisure
    (
        &[
            "hobby",
            "hobbies",
            "activity",
            "activities",
            "pastime",
            "pastimes",
            "leisure",
            "partake",
            "outdoor",
            "outdoors",
        ],
        &[
            "painting",
            "drawing",
            "pottery",
            "hiking",
            "camping",
            "swimming",
            "running",
            "biking",
            "cycling",
            "yoga",
            "reading",
            "cooking",
            "baking",
            "gardening",
            "photography",
            "dancing",
            "fishing",
            "surfing",
            "skiing",
            "climbing",
            "knitting",
            "guitar",
            "piano",
            "chess",
            "volunteering",
            "kayaking",
            "horseback",
        ],
    ),
    // Destress, relaxation, self-care
    (
        &[
            "destress",
            "relax",
            "relaxing",
            "unwind",
            "stress",
            "self-care",
            "selfcare",
            "cope",
            "coping",
        ],
        &[
            "therapy",
            "therapeutic",
            "meditation",
            "meditate",
            "yoga",
            "unplug",
            "nature",
            "walk",
            "walking",
            "hike",
            "pottery",
            "painting",
            "music",
            "calm",
            "peaceful",
            "breathe",
            "journal",
            "bath",
            "massage",
        ],
    ),
    // Sports & athletics
    (
        &[
            "sport",
            "sports",
            "athletic",
            "athletics",
            "exercise",
            "workout",
            "fitness",
        ],
        &[
            "basketball",
            "soccer",
            "football",
            "tennis",
            "baseball",
            "hockey",
            "volleyball",
            "golf",
            "swimming",
            "running",
            "marathon",
            "race",
            "biking",
            "cycling",
            "gym",
            "boxing",
            "martial",
            "surfing",
            "skiing",
            "skating",
            "court",
            "game",
            "match",
            "points",
            "coach",
            "team",
        ],
    ),
    // Books, literature, reading
    (
        &["book", "books", "novel", "novels", "literature", "author"],
        &[
            "reading",
            "read",
            "novel",
            "author",
            "story",
            "stories",
            "memoir",
            "biography",
            "library",
            "chapter",
            "poetry",
            "poem",
            "fiction",
            "classic",
            "series",
        ],
    ),
    // Music, instruments, performers
    (
        &[
            "music",
            "musical",
            "instrument",
            "instruments",
            "band",
            "bands",
            "artist",
            "artists",
            "performer",
            "concert",
            "concerts",
        ],
        &[
            "song",
            "songs",
            "singer",
            "band",
            "concert",
            "album",
            "guitar",
            "piano",
            "violin",
            "cello",
            "drums",
            "flute",
            "trumpet",
            "saxophone",
            "ukulele",
            "bass",
            "classical",
            "jazz",
            "rock",
            "pop",
            "orchestra",
            "choir",
            "playlist",
            "lyrics",
            "melody",
        ],
    ),
    // Food, meals, cuisine, diet
    (
        &[
            "food",
            "foods",
            "meal",
            "meals",
            "dish",
            "dishes",
            "cuisine",
            "diet",
            "dietary",
            "restaurant",
            "restaurants",
        ],
        &[
            "cook",
            "cooking",
            "bake",
            "baking",
            "restaurant",
            "dinner",
            "lunch",
            "breakfast",
            "pizza",
            "pasta",
            "sushi",
            "curry",
            "salad",
            "soup",
            "steak",
            "chicken",
            "vegan",
            "vegetarian",
            "allergy",
            "allergic",
            "recipe",
            "cafe",
            "coffee",
            "tea",
            "dessert",
            "cake",
            "tacos",
            "burger",
        ],
    ),
    // Travel, destinations, places, countries
    (
        &[
            "travel",
            "traveling",
            "trip",
            "trips",
            "vacation",
            "destination",
            "destinations",
            "country",
            "countries",
            "abroad",
            "places",
        ],
        &[
            "flight",
            "airline",
            "hotel",
            "passport",
            "beach",
            "mountain",
            "mountains",
            "island",
            "roadtrip",
            "camping",
            "city",
            "europe",
            "asia",
            "visit",
            "visited",
            "tour",
            "airport",
            "train",
            "cruise",
            "park",
            "museum",
            "forest",
            "lake",
            "cafe",
            "neighborhood",
        ],
    ),
    // Education, school, studies
    (
        &[
            "education",
            "academic",
            "school",
            "college",
            "university",
            "degree",
            "major",
            "study",
            "studying",
            "studies",
        ],
        &[
            "university",
            "college",
            "graduate",
            "graduated",
            "degree",
            "major",
            "thesis",
            "professor",
            "lecture",
            "class",
            "classes",
            "course",
            "exam",
            "scholarship",
            "student",
            "students",
            "campus",
            "diploma",
            "workshop",
        ],
    ),
    // Health, medical, illness, injury, setback
    (
        &[
            "health",
            "medical",
            "illness",
            "disease",
            "injury",
            "injured",
            "accident",
            "setback",
            "condition",
            "symptom",
            "symptoms",
        ],
        &[
            "doctor",
            "surgery",
            "hospital",
            "clinic",
            "medicine",
            "medication",
            "prescription",
            "therapy",
            "diagnosis",
            "recovery",
            "recover",
            "accident",
            "injury",
            "allergy",
            "dentist",
            "checkup",
            "pain",
            "sick",
            "mental",
            "anxiety",
            "depression",
            "broken",
            "sprain",
            "hearing",
            "cpap",
            "tracker",
            "monitor",
            "inhaler",
        ],
    ),
    // Family, relatives, siblings
    (
        &[
            "family",
            "relative",
            "relatives",
            "sibling",
            "siblings",
            "parent",
            "parents",
        ],
        &[
            "mother",
            "mom",
            "father",
            "dad",
            "sister",
            "brother",
            "son",
            "daughter",
            "kid",
            "kids",
            "child",
            "children",
            "grandma",
            "grandpa",
            "grandmother",
            "grandfather",
            "aunt",
            "uncle",
            "cousin",
            "niece",
            "nephew",
            "baby",
            "toddler",
            "fam",
        ],
    ),
    // Housing, residence, moving
    (
        &[
            "housing",
            "residence",
            "reside",
            "apartment",
            "neighborhood",
        ],
        &[
            "apartment",
            "house",
            "rent",
            "renting",
            "mortgage",
            "landlord",
            "roommate",
            "neighborhood",
            "suburb",
            "downtown",
            "relocate",
            "moved",
            "furniture",
            "renovation",
            "kitchen",
            "backyard",
            "lease",
            "spot",
        ],
    ),
    // Art & craft
    (
        &[
            "art",
            "artwork",
            "artworks",
            "craft",
            "crafts",
            "creative",
            "painting",
            "paintings",
        ],
        &[
            "paint",
            "painted",
            "painting",
            "draw",
            "drew",
            "drawing",
            "sketch",
            "sculpt",
            "sculpture",
            "pottery",
            "ceramic",
            "bowl",
            "mural",
            "canvas",
            "gallery",
            "exhibit",
            "exhibition",
            "studio",
            "watercolor",
            "portrait",
            "stained",
            "glass",
            "museum",
            "figurines",
        ],
    ),
    // Events & celebrations
    (
        &[
            "event",
            "events",
            "celebration",
            "celebrations",
            "gathering",
            "occasion",
            "ceremony",
        ],
        &[
            "birthday",
            "wedding",
            "anniversary",
            "graduation",
            "festival",
            "parade",
            "concert",
            "conference",
            "workshop",
            "picnic",
            "reunion",
            "party",
            "speech",
            "talk",
            "show",
            "exhibit",
            "talent",
            "pride",
            "race",
            "reading",
        ],
    ),
    // Nature & outdoors
    (
        &["nature", "wildlife", "scenery", "environment", "landscape"],
        &[
            "hike",
            "hiking",
            "trail",
            "forest",
            "mountain",
            "mountains",
            "lake",
            "river",
            "ocean",
            "beach",
            "park",
            "camp",
            "camping",
            "campfire",
            "garden",
            "flower",
            "flowers",
            "tree",
            "trees",
            "bird",
            "hummingbird",
            "sunset",
            "sunrise",
            "stars",
            "meteor",
            "waterfall",
        ],
    ),
    // Feelings, emotions, frustration, challenges
    (
        &[
            "feeling",
            "feelings",
            "emotion",
            "emotions",
            "mood",
            "reaction",
            "frustration",
            "frustrated",
            "challenge",
            "challenges",
            "struggle",
            "struggles",
        ],
        &[
            "happy",
            "excited",
            "proud",
            "grateful",
            "thankful",
            "thrilled",
            "nervous",
            "anxious",
            "scared",
            "sad",
            "frustrated",
            "discouraged",
            "disappointed",
            "tough",
            "struggle",
            "overwhelmed",
            "inspired",
            "inspiring",
            "motivated",
            "relief",
            "relieved",
            "hope",
            "resilient",
            "down",
        ],
    ),
    // Technology, software, tools
    (
        &[
            "technology",
            "tech",
            "software",
            "hardware",
            "device",
            "devices",
            "coding",
            "programming",
            "computer",
            "tool",
            "tools",
        ],
        &[
            "code",
            "coding",
            "python",
            "rust",
            "javascript",
            "typescript",
            "database",
            "sql",
            "server",
            "cloud",
            "laptop",
            "phone",
            "app",
            "bug",
            "deploy",
            "api",
            "framework",
            "algorithm",
            "model",
            "docker",
            "kubernetes",
            "git",
            "linux",
        ],
    ),
    // Finance, money, budget, purchases
    (
        &[
            "finance",
            "financial",
            "money",
            "budget",
            "cost",
            "price",
            "expense",
            "expenses",
            "purchase",
            "purchased",
            "investment",
        ],
        &[
            "budget",
            "salary",
            "income",
            "savings",
            "save",
            "invest",
            "stock",
            "retirement",
            "loan",
            "debt",
            "rent",
            "mortgage",
            "tax",
            "bank",
            "afford",
            "bought",
            "paid",
            "spent",
            "price",
            "fee",
        ],
    ),
    // Vehicles & transport
    (
        &[
            "vehicle",
            "vehicles",
            "transport",
            "transportation",
            "commute",
            "commuting",
        ],
        &[
            "car",
            "truck",
            "suv",
            "sedan",
            "motorcycle",
            "bicycle",
            "bike",
            "train",
            "subway",
            "bus",
            "drive",
            "driving",
            "garage",
            "electric",
            "hybrid",
            "flight",
            "roadtrip",
        ],
    ),
    // Movies, shows, media
    (
        &[
            "movie",
            "movies",
            "film",
            "films",
            "show",
            "shows",
            "television",
            "series",
            "entertainment",
            "media",
        ],
        &[
            "movie",
            "film",
            "cinema",
            "theater",
            "netflix",
            "episode",
            "season",
            "documentary",
            "screenplay",
            "script",
            "director",
            "actor",
            "actress",
            "character",
            "characters",
            "comedy",
            "drama",
            "thriller",
        ],
    ),
    // Preferences & favorites
    (
        &[
            "preference",
            "preferences",
            "favorite",
            "favorites",
            "favourite",
            "prefer",
            "prefers",
            "taste",
        ],
        &[
            "love",
            "loved",
            "favorite",
            "prefer",
            "enjoy",
            "obsessed",
            "fan",
            "passion",
            "passionate",
            "keen",
            "fond",
            "hate",
            "dislike",
            "avoid",
            "allergic",
        ],
    ),
    // Plans, goals, dreams, ambitions
    (
        &[
            "goal",
            "goals",
            "dream",
            "dreams",
            "ambition",
            "ambitions",
            "aspiration",
            "plan",
            "plans",
            "planning",
        ],
        &[
            "plan",
            "planning",
            "goal",
            "dream",
            "hope",
            "hoping",
            "aim",
            "intend",
            "researching",
            "applying",
            "saving",
            "preparing",
            "future",
            "someday",
        ],
    ),
    // Photography, camera, optics
    (
        &[
            "photography",
            "camera",
            "cameras",
            "photo",
            "photos",
            "lens",
            "lenses",
            "accessories",
        ],
        &[
            "camera",
            "lens",
            "flash",
            "tripod",
            "sony",
            "canon",
            "nikon",
            "dslr",
            "mirrorless",
            "shutter",
            "aperture",
            "lighting",
            "shoot",
            "portrait",
            "charger",
            "power",
            "cable",
            "adapter",
        ],
    ),
    // Electronics, battery, power, gadgets
    (
        &[
            "battery",
            "charging",
            "charger",
            "phone",
            "smartphone",
            "gadget",
            "gadgets",
        ],
        &[
            "charger",
            "charging",
            "power",
            "bank",
            "wireless",
            "cable",
            "adapter",
            "battery",
            "smartphone",
            "iphone",
            "android",
            "laptop",
            "headphones",
            "earbuds",
            "usb",
            "portable",
            "accessories",
            "tech",
        ],
    ),
    // Cooking, baking, ingredients, kitchen, citrus
    (
        &[
            "ingredients",
            "ingredient",
            "homegrown",
            "baking",
            "bake",
            "cookie",
            "cookies",
            "recipe",
            "recipes",
            "dinner",
            "kitchen",
            "serve",
            "citrus",
            "cocktail",
            "cocktails",
        ],
        &[
            "sugar",
            "flour",
            "butter",
            "vanilla",
            "chocolate",
            "oven",
            "dough",
            "bread",
            "sourdough",
            "cake",
            "pastry",
            "muffin",
            "pie",
            "croissant",
            "herbs",
            "basil",
            "mint",
            "tomatoes",
            "garden",
            "harvest",
            "spice",
            "spices",
            "flavor",
            "lemon",
            "lime",
            "orange",
            "grapefruit",
            "cooking",
            "cook",
            "bake",
            "baking",
            "pan",
            "roast",
            "grill",
            "salad",
            "pasta",
        ],
    ),
    // Food delivery & takeout
    (
        &["delivery", "takeout", "takeaway"],
        &[
            "doordash",
            "ubereats",
            "grubhub",
            "instacart",
            "postmates",
            "uber",
            "takeout",
            "order",
            "ordered",
            "restaurant",
            "courier",
        ],
    ),
    // Museums, exhibits, charity, volunteering
    (
        &[
            "museum",
            "museums",
            "exhibit",
            "exhibits",
            "charity",
            "volunteer",
            "volunteering",
        ],
        &[
            "gallery",
            "exhibition",
            "sculpture",
            "painting",
            "artifact",
            "tour",
            "guided",
            "fundraiser",
            "donation",
            "nonprofit",
            "shelter",
            "drive",
            "event",
            "community",
        ],
    ),
    // Research, publications, conferences, academic literature
    (
        &[
            "publications",
            "publication",
            "papers",
            "paper",
            "conferences",
            "conference",
            "research",
            "journal",
        ],
        &[
            "paper",
            "research",
            "conference",
            "journal",
            "study",
            "algorithm",
            "model",
            "learning",
            "neural",
            "clinical",
            "medical",
            "analysis",
            "benchmark",
            "workshop",
            "preprint",
            "field",
            "advancements",
        ],
    ),
    // Citations, formatting, privacy, security
    (
        &[
            "citations",
            "citation",
            "references",
            "sources",
            "formatting",
            "privacy",
            "security",
            "safe",
        ],
        &[
            "apa",
            "mla",
            "citation",
            "bibliography",
            "format",
            "formatting",
            "style",
            "encryption",
            "encrypt",
            "password",
            "vpn",
            "backup",
            "privacy",
            "auth",
            "token",
            "https",
            "security",
        ],
    ),
    // Shopping, footwear, wardrobe
    (
        &[
            "sneakers", "sneaker", "shoes", "shoe", "clothing", "outfit", "wardrobe",
        ],
        &[
            "nike",
            "adidas",
            "shoes",
            "sneakers",
            "boots",
            "jacket",
            "shirt",
            "dress",
            "jeans",
            "brand",
            "leather",
            "running",
            "ultraboost",
            "vapormax",
        ],
    ),
];

struct LexiconMaps {
    morph: HashMap<&'static str, Vec<&'static str>>,
    concept: HashMap<&'static str, Vec<&'static str>>,
}

fn maps() -> &'static LexiconMaps {
    static MAPS: OnceLock<LexiconMaps> = OnceLock::new();
    MAPS.get_or_init(|| {
        let mut morph: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
        for group in MORPHOLOGY_GROUPS {
            for &word in *group {
                let entry = morph.entry(word).or_default();
                for &peer in *group {
                    if peer != word && !entry.contains(&peer) {
                        entry.push(peer);
                    }
                }
            }
        }
        let mut concept: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
        for &(triggers, targets) in CONCEPT_FRAMES {
            for &trigger in triggers {
                let entry = concept.entry(trigger).or_default();
                for &target in targets {
                    if target != trigger && !entry.contains(&target) {
                        entry.push(target);
                    }
                }
            }
        }
        LexiconMaps { morph, concept }
    })
}

/// Extract clean lowercase ASCII words from a query string (splitting on
/// non-alphanumeric characters except internal hyphens like `self-care`).
fn raw_query_words(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in query.split(|c: char| !c.is_alphanumeric() && c != '-') {
        let w = part.trim_matches('-').to_lowercase();
        if w.len() >= 2 && seen.insert(w.clone()) {
            out.push(w);
        }
    }
    out
}

/// Return every unique static target word in the morphology and concept tables
/// so callers can pre-stem the static lexicon once per process in O(1) per query.
pub fn all_target_terms() -> Vec<&'static str> {
    let mut seen: HashSet<&'static str> = HashSet::new();
    let mut out = Vec::new();
    for group in MORPHOLOGY_GROUPS {
        for &w in *group {
            if seen.insert(w) {
                out.push(w);
            }
        }
    }
    for &(_, targets) in CONCEPT_FRAMES {
        for &w in targets {
            if seen.insert(w) {
                out.push(w);
            }
        }
    }
    out
}

/// Return bidirectional irregular-morphology equivalents for a single lowercase
/// word (excluding itself). Used by Constellation and Concept Bridge alike.
pub fn morphology_variants(word: &str) -> &'static [&'static str] {
    maps().morph.get(word).map(Vec::as_slice).unwrap_or(&[])
}

/// Deterministically expand a recall query into auditable irregular-morphology
/// and directional concept-lattice target terms (never emitting words already
/// present verbatim in the query).
pub fn expand_query_terms(query: &str) -> Vec<LexiconExpansion> {
    let m = maps();
    let words = raw_query_words(query);
    let raw_set: HashSet<&str> = words.iter().map(String::as_str).collect();
    let mut best: HashMap<&'static str, LexiconExpansion> = HashMap::new();
    let mut order: Vec<&'static str> = Vec::new();

    for w in &words {
        if let Some(peers) = m.morph.get(w.as_str()) {
            for &target in peers {
                if raw_set.contains(target) {
                    continue;
                }
                let cand = LexiconExpansion {
                    source_term: w.clone(),
                    target_term: target,
                    kind: ExpansionKind::Morphology,
                    weight: 1.0,
                };
                match best.get_mut(target) {
                    Some(prev) if cand.weight > prev.weight => *prev = cand,
                    Some(_) => {}
                    None => {
                        order.push(target);
                        best.insert(target, cand);
                    }
                }
            }
        }
        if let Some(targets) = m.concept.get(w.as_str()) {
            for &target in targets {
                if raw_set.contains(target) {
                    continue;
                }
                let cand = LexiconExpansion {
                    source_term: w.clone(),
                    target_term: target,
                    kind: ExpansionKind::Concept,
                    weight: 0.52,
                };
                match best.get_mut(target) {
                    Some(prev) if cand.weight > prev.weight => *prev = cand,
                    Some(_) => {}
                    None => {
                        order.push(target);
                        best.insert(target, cand);
                    }
                }
            }
        }
    }

    order.into_iter().filter_map(|t| best.remove(t)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irregular_morphology_is_bidirectional_and_excludes_self() {
        assert!(morphology_variants("bought").contains(&"buy"));
        assert!(morphology_variants("buy").contains(&"bought"));
        assert!(!morphology_variants("buy").contains(&"buy"));
        assert!(morphology_variants("children").contains(&"kids"));
        assert!(morphology_variants("competitions").contains(&"contest"));
    }

    #[test]
    fn concept_expansion_is_strictly_directional_no_sibling_leakage() {
        let pet_exp = expand_query_terms("What pet does Maria own?");
        assert!(pet_exp
            .iter()
            .any(|e| e.target_term == "dog" && e.kind == ExpansionKind::Concept));
        // Specific query "dog" should expand to irregular/exact dog synonyms
        // (puppy/doggies), NOT unrelated pet siblings like "hamster" or "turtle".
        let dog_exp = expand_query_terms("Where did Maria walk her dog?");
        assert!(dog_exp
            .iter()
            .any(|e| e.target_term == "doggies" && e.kind == ExpansionKind::Morphology));
        assert!(!dog_exp.iter().any(|e| e.target_term == "hamster"));
        assert!(!dog_exp.iter().any(|e| e.target_term == "turtle"));
    }

    #[test]
    fn expansion_never_repeats_verbatim_query_terms() {
        let exp = expand_query_terms("What books has Melanie read?");
        assert!(!exp.iter().any(|e| e.target_term == "read"));
        assert!(exp.iter().any(|e| e.target_term == "novel"));
    }
}
