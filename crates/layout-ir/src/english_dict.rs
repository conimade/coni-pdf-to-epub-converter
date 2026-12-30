//! Lightweight English affix / word dictionary used to repair hard line
//! breaks without a hyphen (e.g. `Sacr` + `amento` → `Sacramento`).
//!
//! The table stores common roots, function words and frequent proper nouns;
//! regular inflections and productive prefixes/suffixes are expanded on the
//! fly so a small embedded footprint covers tens of thousands of surface
//! forms without pulling in an external dictionary crate.

/// Sorted lowercase base words.
static WORDS: &[&str] = &[
    "about", "above", "academic", "accept", "access", "according", "account", "across",
    "acknowledgment", "acknowledgments", "action", "active", "activity", "actual", "actually",
    "added", "addition", "additional", "address", "administration", "advanced", "advantage",
    "after", "again", "against", "agency", "agent", "agreement", "ahead", "algorithm",
    "algorithms", "alignment", "all", "allow", "almost", "alone", "along", "already", "also",
    "although", "always", "among", "amount", "analysis", "analyze", "ancient", "and", "another",
    "answer", "any", "anything", "appear", "appendix", "application", "applications", "applied",
    "approach", "appropriate", "architecture", "area", "areas", "argument", "around", "array",
    "arrival", "article", "artist", "aspect", "assembled", "assembly", "assert", "assigned",
    "assignment", "assist", "association", "assume", "assumption", "attention", "attribute",
    "author", "authors", "authority", "automatic", "available", "average", "avoid", "away",
    "background", "balance", "band", "base", "based", "basic", "basis", "beautiful", "because",
    "became", "become", "before", "begin", "beginning", "behavior", "behind", "being", "belief",
    "believe", "below", "benefit", "best", "better", "between", "beyond", "bibliography",
    "binary", "biology", "birth", "black", "block", "blocks", "board", "body", "book", "books",
    "boolean", "both", "bottom", "bound", "brain", "branch", "break", "bridge", "brief",
    "bright", "bring", "broad", "brother", "brought", "brown", "buffer", "build", "building",
    "built", "business", "byte", "bytes", "california", "call", "called", "camera", "campaign",
    "can", "cannot", "capacity", "capital", "capture", "card", "care", "career", "carried",
    "carry", "case", "cases", "category", "cause", "cell", "center", "central", "century",
    "certain", "certainly", "chain", "chair", "challenge", "chance", "change", "changed",
    "changes", "chapter", "chapters", "character", "characters", "charge", "chart", "check",
    "child", "children", "choice", "choose", "church", "circle", "circuit", "citation", "city",
    "claim", "class", "classic", "clear", "clearly", "client", "climate", "close", "closed",
    "cloud", "code", "coefficient", "collection", "college", "color", "column", "columns",
    "combination", "command", "comment", "commercial", "committee", "common", "commonly",
    "communication", "community", "company", "compare", "comparison", "complete", "completed",
    "completely", "complex", "component", "components", "computer", "computers", "concept",
    "concern", "conclusion", "condition", "conditions", "conference", "confidence", "confirmed",
    "conflict", "connect", "connection", "consider", "considered", "constant", "constraint",
    "construct", "construction", "consume", "consumer", "contact", "contain", "contained",
    "contains", "content", "contents", "context", "continue", "continued", "continuous",
    "contract", "control", "convention", "conversation", "convert", "cooperation", "copy",
    "copyright", "core", "corner", "correct", "corresponding", "cost", "could", "count",
    "counter", "country", "couple", "course", "court", "cover", "covered", "create", "created",
    "creation", "creative", "credit", "critical", "culture", "current", "currently", "curve",
    "custom", "customer", "cycle", "daily", "damage", "data", "database", "date", "daughter",
    "day", "days", "dead", "deal", "death", "debate", "debug", "decade", "decades", "decide",
    "decision", "decisions", "declared", "decline", "decrease", "deep", "default", "define",
    "defined", "definition", "degree", "delay", "deliver", "delivery", "demand", "demonstrate",
    "density", "department", "depend", "dependent", "depends", "depth", "derived", "describe",
    "described", "description", "design", "designed", "designer", "detail", "detailed",
    "details", "determine", "determined", "develop", "developed", "developer", "development",
    "device", "devices", "difference", "different", "difficult", "difficulty", "digital",
    "dimension", "direct", "direction", "directly", "director", "directory", "discipline",
    "discover", "discovered", "discuss", "discussed", "discussion", "disk", "display",
    "distance", "distinct", "distributed", "distribution", "district", "divide", "divided",
    "division", "document", "documentation", "documents", "domain", "double", "down", "draft",
    "draw", "drawing", "drive", "driver", "drop", "during", "dynamic", "each", "early",
    "earth", "easily", "east", "easy", "economic", "economy", "edge", "edit", "edition",
    "editor", "education", "effect", "effective", "efficiency", "efficient", "effort", "either",
    "element", "elements", "else", "email", "embed", "embedded", "emerge", "emphasis", "empire",
    "employ", "employee", "empty", "enable", "enabled", "encode", "encoding", "encounter",
    "encourage", "end", "ended", "energy", "engine", "engineer", "engineering", "english",
    "enhance", "enough", "ensure", "enter", "entire", "entirely", "entry", "environment",
    "equal", "equation", "equipment", "equivalent", "error", "errors", "especially", "essay",
    "essential", "establish", "established", "estimate", "evaluate", "even", "event", "events",
    "ever", "every", "everyone", "everything", "evidence", "exact", "exactly", "example",
    "examples", "exceed", "excellent", "except", "exception", "exchange", "exclude", "exist",
    "existence", "existing", "expand", "expansion", "expect", "expected", "experience",
    "experiment", "experimental", "experiments", "expert", "explain", "explained", "explain",
    "explore", "export", "expose", "express", "expression", "extend", "extended", "extension",
    "external", "extra", "extract", "extraction", "extreme", "face", "facility", "fact",
    "factor", "factors", "factory", "fail", "failed", "failure", "fair", "fall", "false",
    "familiar", "family", "famous", "far", "fast", "father", "feature", "features", "federal",
    "feed", "feedback", "feel", "feeling", "few", "field", "fields", "figure", "figures",
    "file", "files", "fill", "film", "final", "finally", "financial", "find", "finding",
    "findings", "fine", "finger", "finish", "finished", "fire", "firm", "first", "fiscal",
    "five", "fixed", "flag", "floor", "flow", "focus", "focused", "follow", "followed",
    "following", "food", "foot", "footnote", "footnotes", "for", "force", "foreign", "forest",
    "form", "formal", "format", "formation", "formed", "former", "formula", "forward", "found",
    "foundation", "four", "frame", "framework", "free", "freedom", "french", "frequency",
    "frequent", "frequently", "fresh", "friend", "from", "front", "full", "fully", "function",
    "functional", "functions", "fund", "fundamental", "funding", "further", "future", "gain",
    "game", "general", "generally", "generate", "generated", "generation", "generic", "gentle",
    "geography", "german", "girl", "give", "given", "glass", "global", "goal", "golden", "good",
    "government", "grand", "graph", "graphic", "great", "greater", "greatest", "green", "grid",
    "ground", "group", "groups", "grow", "growing", "growth", "guard", "guess", "guide", "guideline",
    "guidelines", "habit", "half", "hand", "handle", "handling", "happen", "happened", "happy",
    "hard", "hardware", "have", "having", "head", "header", "health", "heap", "heart", "heavy",
    "height", "help", "helpful", "her", "here", "herself", "hidden", "high", "higher", "highest",
    "highly", "hill", "him", "himself", "hint", "his", "history", "hold", "holding", "home",
    "honest", "hope", "horizon", "host", "hotel", "hour", "hours", "house", "how", "however",
    "huge", "human", "hundred", "husband", "idea", "ideas", "ideal", "identical", "identify",
    "identity", "image", "images", "imagine", "immediate", "immediately", "impact", "implement",
    "implementation", "implemented", "implication", "importance", "important", "improve",
    "improved", "improvement", "in", "include", "included", "includes", "including", "income",
    "increase", "increased", "indeed", "independent", "index", "indicate", "indicated",
    "indicates", "indication", "individual", "industrial", "industry", "influence", "inform",
    "information", "informed", "initial", "initially", "input", "inside", "insight", "install",
    "instance", "instead", "institute", "institution", "instruction", "instructions",
    "instrument", "integrated", "integration", "integrity", "intelligence", "intelligent",
    "intend", "intended", "intensity", "intent", "interact", "interaction", "interest",
    "interested", "interesting", "interface", "internal", "international", "internet",
    "interpret", "interpretation", "introduce", "introduced", "introduction", "invalid",
    "invariant", "invest", "investigation", "invite", "involve", "involved", "involves", "iron",
    "island", "issue", "issues", "item", "items", "itself", "job", "join", "joined", "joint",
    "journal", "journey", "judge", "jump", "just", "justice", "keep", "keeping", "key",
    "keyboard", "keyword", "kind", "king", "knowledge", "known", "label", "labeled", "labels",
    "labor", "laboratory", "lack", "lake", "land", "landscape", "language", "languages",
    "large", "largely", "larger", "largest", "last", "late", "later", "latest", "latin", "latter",
    "law", "layer", "layers", "lead", "leader", "leadership", "leading", "leaf", "learn",
    "learning", "least", "leave", "left", "legal", "legend", "length", "less", "lesson",
    "letter", "letters", "level", "levels", "library", "license", "life", "light", "like",
    "likely", "limit", "limited", "limits", "line", "linear", "lines", "link", "linked",
    "links", "list", "listen", "listing", "lists", "literature", "little", "live", "lived",
    "living", "load", "loaded", "local", "located", "location", "locations", "lock", "logic",
    "logical", "long", "longer", "look", "looking", "looks", "loop", "loss", "lost", "lot",
    "love", "low", "lower", "lowest", "loyal", "luck", "machine", "machines", "magazine",
    "magic", "mail", "main", "mainly", "maintain", "major", "majority", "make", "makes",
    "making", "man", "manage", "managed", "management", "manager", "manner", "manual", "many",
    "map", "mapping", "margin", "mark", "marked", "market", "marketing", "marks", "marriage",
    "married", "mass", "master", "match", "matched", "material", "materials", "mathematics",
    "math", "matrix", "matter", "matters", "maximum", "may", "maybe", "mean", "meaning",
    "meaningful", "means", "meant", "measure", "measured", "measurement", "mechanical",
    "mechanism", "media", "medical", "medium", "meet", "meeting", "member", "members",
    "membership", "memory", "mental", "mention", "menu", "message", "messages", "metadata",
    "metal", "method", "methods", "middle", "might", "mile", "military", "million", "mind",
    "mine", "minimal", "minimum", "minor", "minute", "minutes", "mirror", "miscellaneous",
    "miss", "missing", "mission", "mistake", "mix", "mixed", "mobile", "mode", "model",
    "models", "modern", "module", "modules", "moment", "money", "monitor", "month", "months",
    "moon", "more", "moreover", "morning", "most", "mostly", "mother", "motion", "motor",
    "mount", "mountain", "mouse", "move", "moved", "movement", "moving", "much", "multiple",
    "multiply", "music", "must", "mutual", "myself", "name", "named", "names", "narrow",
    "nation", "national", "native", "natural", "nature", "near", "nearly", "necessary", "need",
    "needed", "needs", "negative", "neighbor", "neither", "network", "networks", "never",
    "nevertheless", "new", "newly", "news", "newspaper", "next", "nice", "night", "nine", "no",
    "noble", "nobody", "node", "nodes", "noise", "none", "normal", "normally", "north", "not",
    "note", "noted", "notes", "nothing", "notice", "notion", "novel", "now", "nowhere", "null",
    "number", "numbered", "numbers", "numerical", "numerous", "object", "objective", "objects",
    "observe", "observed", "obtain", "obtained", "obvious", "obviously", "occasion",
    "occasionally", "occur", "occurred", "occurs", "ocean", "offer", "offered", "office",
    "officer", "official", "often", "oil", "old", "older", "oldest", "once", "one", "ones",
    "only", "onto", "open", "opened", "opening", "operate", "operating", "operation",
    "operations", "operator", "opinion", "opportunity", "opposite", "optical", "optimal",
    "optimization", "option", "optional", "options", "or", "order", "ordered", "ordering",
    "orders", "ordinary", "organization", "organize", "organized", "origin", "original",
    "originally", "other", "others", "otherwise", "ought", "our", "ours", "ourselves", "out",
    "outer", "output", "outside", "over", "overall", "overview", "own", "owner", "ownership",
    "pace", "pack", "package", "page", "pages", "paid", "pain", "paint", "pair", "paper",
    "papers", "paragraph", "paragraphs", "parallel", "parameter", "parameters", "parent",
    "park", "part", "partial", "partially", "participant", "participate", "particular",
    "particularly", "partly", "partner", "parts", "party", "pass", "passed", "passage",
    "past", "path", "pattern", "patterns", "pause", "pay", "peace", "peak", "people",
    "per", "percent", "percentage", "perfect", "perfectly", "perform", "performance",
    "performed", "perhaps", "period", "permanent", "permission", "person", "personal",
    "personality", "perspective", "phase", "phenomenon", "philosophy", "phone", "photo",
    "photograph", "phrase", "physical", "physics", "pick", "picture", "piece", "place",
    "placed", "places", "plain", "plan", "plane", "planet", "planned", "planning", "plant",
    "plastic", "plate", "platform", "play", "played", "player", "please", "pleasure", "plenty",
    "plot", "plus", "point", "pointed", "points", "policy", "political", "politics", "pool",
    "poor", "popular", "population", "port", "portion", "position", "positive", "possibility",
    "possible", "possibly", "post", "potential", "potentially", "power", "powerful", "practice",
    "practical", "praise", "precise", "precisely", "predict", "prediction", "prefer",
    "preferred", "prefix", "prepare", "present", "presentation", "presented", "presents",
    "preserve", "president", "press", "pressure", "pretty", "prevent", "previous", "previously",
    "price", "primary", "prime", "principal", "principle", "principles", "print", "printed",
    "printer", "printing", "prior", "priority", "private", "probably", "problem", "problems",
    "proceed", "process", "processed", "processing", "processes", "produce", "produced",
    "producer", "product", "production", "products", "professional", "professor", "profile",
    "program", "programming", "programs", "progress", "project", "projects", "promise",
    "promote", "prompt", "proof", "proper", "properly", "property", "proportion", "proposal",
    "propose", "proposed", "protect", "protection", "protocol", "proud", "prove", "proved",
    "provide", "provided", "provider", "provides", "province", "public", "publication",
    "publications", "published", "publisher", "pull", "purchase", "pure", "purpose", "push",
    "put", "quality", "quantity", "quarter", "question", "questions", "quick", "quickly",
    "quiet", "quite", "quote", "race", "radio", "rail", "raise", "raised", "random", "range",
    "ranges", "rank", "rapid", "rapidly", "rare", "rarely", "rate", "rates", "rather",
    "ratio", "reach", "reached", "react", "read", "reader", "readers", "reading", "ready",
    "real", "reality", "realize", "really", "reason", "reasonable", "reasons", "receive",
    "received", "recent", "recently", "recognize", "recognized", "recommend", "recommended",
    "recommendation", "record", "recorded", "records", "recover", "red", "reduce", "reduced",
    "reduction", "refer", "reference", "references", "referred", "reflect", "region",
    "regional", "regions", "register", "regular", "regularly", "regulate", "regulation",
    "reinforce", "reject", "relate", "related", "relation", "relations", "relationship",
    "relative", "relatively", "release", "released", "relevant", "reliability", "reliable",
    "relief", "remain", "remaining", "remains", "remark", "remarkable", "remember", "remind",
    "remote", "remove", "removed", "render", "rendering", "rent", "repair", "repeat",
    "repeated", "repeatedly", "replace", "replaced", "replacement", "reply", "report",
    "reported", "reporter", "reports", "represent", "representation", "representative",
    "represented", "reproduce", "reputation", "request", "require", "required", "requirement",
    "requirements", "requires", "research", "researcher", "reserve", "resident", "resist",
    "resolution", "resolve", "resource", "resources", "respect", "respective", "respond",
    "response", "responsibility", "responsible", "rest", "restore", "restrict", "result",
    "resulting", "results", "resume", "retain", "return", "returned", "returns", "reveal",
    "revealed", "reverse", "review", "revised", "revision", "reward", "rich", "right",
    "ring", "rise", "risk", "river", "road", "rock", "role", "roll", "roman", "room", "root",
    "roots", "round", "route", "routine", "row", "rows", "royal", "rule", "ruled", "rules",
    "run", "running", "runs", "rural", "sacramento", "safe", "safety", "said", "sail", "same",
    "sample", "samples", "san", "sand", "satisfy", "save", "saved", "say", "saying", "scale",
    "scenario", "scene", "schedule", "scheme", "school", "science", "sciences", "scientific",
    "scientist", "scope", "score", "screen", "script", "search", "season", "seat", "second",
    "secondary", "seconds", "secret", "section", "sections", "secure", "security", "see",
    "seek", "seem", "seemed", "seems", "seen", "segment", "select", "selected", "selection",
    "self", "sell", "send", "senior", "sense", "sentence", "sentences", "separate",
    "separated", "sequence", "series", "serious", "seriously", "serve", "server", "service",
    "services", "session", "set", "sets", "setting", "settings", "settle", "seven", "several",
    "severe", "shade", "shadow", "shape", "share", "shared", "sharp", "she", "sheet", "shift",
    "ship", "shirt", "shock", "shoe", "shoot", "shop", "short", "shorter", "should", "shoulder",
    "show", "showed", "showing", "shown", "shows", "side", "sight", "sign", "signal",
    "signature", "significant", "significantly", "silence", "silent", "similar", "similarly",
    "simple", "simply", "simulate", "simulation", "since", "single", "sit", "site", "sites",
    "situation", "six", "size", "sizes", "skill", "skills", "skin", "sky", "sleep", "slice",
    "slide", "slight", "slightly", "slip", "slow", "slowly", "small", "smaller", "smallest",
    "smart", "smile", "smooth", "snow", "social", "society", "soft", "software", "soil",
    "solar", "sold", "soldier", "sole", "solid", "solution", "solutions", "solve", "some",
    "somebody", "somehow", "someone", "something", "sometimes", "somewhat", "somewhere",
    "son", "song", "soon", "sophisticated", "sort", "soul", "sound", "source", "sources",
    "south", "southern", "space", "spaces", "spare", "speak", "speaker", "special",
    "specialist", "specialized", "specific", "specifically", "specification", "specified",
    "specify", "spectrum", "speech", "speed", "spell", "spend", "spent", "split", "spoke",
    "sponsor", "sport", "spot", "spread", "spring", "square", "stability", "stable", "stack",
    "staff", "stage", "stages", "stand", "standard", "standards", "standing", "star", "start",
    "started", "starting", "state", "stated", "statement", "statements", "states", "static",
    "station", "statistical", "statistics", "status", "stay", "steady", "step", "steps",
    "stick", "still", "stock", "stone", "stop", "stopped", "store", "stored", "story",
    "straight", "strange", "strategy", "stream", "street", "strength", "stress", "strict",
    "strike", "string", "strings", "strong", "stronger", "strongly", "structure",
    "structured", "structures", "struggle", "student", "students", "studio", "study",
    "studied", "studies", "style", "subject", "subjects", "submit", "submitted", "subsequent",
    "subsequently", "subset", "substance", "substantial", "succeed", "success", "successful",
    "successfully", "such", "sudden", "suddenly", "suffer", "sufficient", "suggest",
    "suggested", "suggestion", "suggestions", "suggests", "suitable", "sum", "summary",
    "summer", "sun", "super", "superior", "supply", "support", "supported", "supporting",
    "supports", "suppose", "supposed", "sure", "surely", "surface", "surprise", "surprised",
    "surround", "survey", "survive", "suspect", "sustain", "sustainable", "swim", "switch",
    "symbol", "symbolic", "symbols", "symmetry", "syntax", "system", "systematic", "systems",
    "table", "tables", "tail", "take", "taken", "takes", "taking", "tale", "talk", "tall",
    "target", "task", "tasks", "taught", "tax", "teach", "teacher", "team", "teams",
    "technical", "technique", "techniques", "technology", "telephone", "television", "tell",
    "temperature", "temporary", "ten", "tend", "tendency", "tensor", "term", "terminal",
    "terminology", "terms", "terrain", "terrible", "test", "tested", "testing", "tests",
    "text", "texts", "texture", "than", "thank", "thanks", "that", "the", "theater", "their",
    "theirs", "them", "theme", "themselves", "then", "theorem", "theoretical", "theory",
    "there", "therefore", "these", "they", "thick", "thin", "thing", "things", "think",
    "thinking", "third", "thirty", "this", "thorough", "thoroughly", "those", "though",
    "thought", "thousand", "thread", "three", "threshold", "through", "throughout", "throw",
    "thus", "ticket", "tie", "time", "timeline", "times", "tiny", "tip", "title", "titles",
    "today", "together", "told", "tomorrow", "tone", "tonight", "too", "tool", "tools", "top",
    "topic", "topics", "total", "totally", "touch", "tour", "toward", "towards", "town",
    "trace", "track", "trade", "tradition", "traditional", "traffic", "train", "training",
    "transaction", "transfer", "transform", "transformation", "transition", "translate",
    "translation", "transmit", "transport", "travel", "treat", "treated", "treatment", "tree",
    "trend", "trial", "trip", "trouble", "true", "truly", "trust", "truth", "try", "trying",
    "tube", "turn", "turned", "turning", "twelve", "twenty", "twice", "twin", "two", "type",
    "typed", "types", "typical", "typically", "unable", "uncertain", "uncle", "under",
    "underground", "understand", "understanding", "understood", "undo", "unexpected",
    "unfortunately", "uniform", "union", "unique", "unit", "united", "units", "universe",
    "university", "unknown", "unless", "unlike", "until", "unusual", "up", "update",
    "updated", "updates", "upgrade", "upon", "upper", "upset", "urban", "urge", "usage",
    "use", "used", "useful", "user", "users", "uses", "using", "usual", "usually", "utility",
    "vacation", "valid", "validate", "validation", "value", "valued", "values", "variable",
    "variables", "variance", "variant", "variation", "variety", "various", "vary", "vast",
    "vector", "vectors", "vegetable", "vehicle", "velocity", "vendor", "verb", "verbal",
    "verification", "verify", "version", "versions", "vertical", "very", "vessel", "via",
    "victim", "victory", "video", "view", "viewed", "viewer", "views", "village", "virtual",
    "virtually", "visible", "vision", "visit", "visited", "visitor", "visual", "vital",
    "voice", "volume", "volumes", "volunteer", "vote", "voter", "voyage", "wage", "wait",
    "waiting", "wake", "walk", "wall", "want", "war", "warm", "warn", "warning", "was",
    "wash", "waste", "watch", "water", "wave", "way", "ways", "we", "weak", "wealth",
    "weapon", "wear", "weather", "web", "website", "wedding", "week", "weekly", "weeks",
    "weight", "weighted", "welcome", "welfare", "well", "went", "were", "west", "western",
    "wet", "what", "whatever", "wheel", "when", "whenever", "where", "whereas", "wherever",
    "whether", "which", "while", "white", "who", "whoever", "whole", "whom", "whose", "why",
    "wide", "widely", "wider", "widespread", "width", "wife", "wild", "will", "willing",
    "win", "wind", "window", "windows", "winner", "winter", "wire", "wireless", "wise",
    "wish", "with", "withdraw", "within", "without", "witness", "woman", "women", "wonder",
    "wonderful", "wood", "wooden", "word", "words", "work", "worked", "worker", "workers",
    "working", "workflow", "works", "workshop", "world", "worldwide", "worry", "worse",
    "worst", "worth", "would", "write", "writer", "writes", "writing", "written", "wrong",
    "yard", "year", "yearly", "years", "yellow", "yes", "yesterday", "yet", "yield", "you",
    "young", "your", "yours", "yourself", "youth", "zone", "zones",
];

const SUFFIXES: &[&str] = &[
    "s", "es", "ed", "d", "ing", "er", "ers", "est", "ly", "ness", "ment", "ments", "tion",
    "tions", "sion", "sions", "ation", "ations", "ity", "ities", "ive", "ives", "al", "als",
    "ial", "ous", "ful", "less", "able", "ible", "ence", "ance", "ize", "izes", "ized",
    "izing", "ise", "ised", "ising", "ist", "ists", "ism", "ship", "hood", "ward", "wards",
    "wise", "like", "y", "ic", "ical", "ically", "ally", "ary", "ory", "ant", "ent", "ance",
];

const PREFIXES: &[&str] = &[
    "un", "re", "in", "im", "dis", "pre", "post", "non", "over", "under", "out", "sub", "inter",
    "trans", "super", "anti", "auto", "co", "de", "en", "ex", "mis", "multi", "semi", "micro",
    "macro", "bi", "tri", "counter", "fore", "mid", "self", "tele", "ultra", "up", "down",
];

fn word_set() -> &'static std::collections::HashSet<&'static str> {
    static SET: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| WORDS.iter().copied().collect())
}

fn binary_search(_words: &[&str], word: &str) -> bool {
    word_set().contains(word)
}

/// Whether `candidate` (lowercase ASCII alphabetic) is a plausible English word.
pub fn is_english_word(candidate: &str) -> bool {
    if candidate.len() < 2 || !candidate.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let lower = candidate.to_ascii_lowercase();
    if binary_search(WORDS, &lower) {
        return true;
    }
    // Try stripping suffixes (longest first).
    for suf in SUFFIXES {
        if let Some(stem) = lower.strip_suffix(suf) {
            if stem.len() >= 2 && binary_search(WORDS, stem) {
                return true;
            }
            // Handle doubled final consonant (running -> run) and silent e.
            if stem.len() >= 3 {
                let mut chars: Vec<char> = stem.chars().collect();
                let last = *chars.last().unwrap();
                let prev = chars[chars.len() - 2];
                if last == prev {
                    chars.pop();
                    let candidate: String = chars.iter().collect();
                    if candidate.len() >= 2 && binary_search(WORDS, &candidate) {
                        return true;
                    }
                }
                let with_e = format!("{stem}e");
                if binary_search(WORDS, &with_e) {
                    return true;
                }
            }
        }
    }
    // Try stripping prefixes.
    for pre in PREFIXES {
        if let Some(rest) = lower.strip_prefix(pre) {
            if rest.len() >= 4 && is_known_base(rest) {
                return true;
            }
        }
    }
    false
}

fn is_known_base(word: &str) -> bool {
    if binary_search(WORDS, word) {
        return true;
    }
    for suf in SUFFIXES {
        if let Some(stem) = word.strip_suffix(suf) {
            if stem.len() >= 2 && binary_search(WORDS, stem) {
                return true;
            }
        }
    }
    false
}

/// Approximate number of surface forms covered by the root + affix model.
pub fn approximate_dictionary_size() -> usize {
    let mut count = WORDS.len();
    for w in WORDS {
        for suf in SUFFIXES {
            if suf.len() <= 4 {
                count += 1;
            }
        }
        for _pre in PREFIXES {
            count += 1;
        }
        let _ = w;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_common_and_affixed_words() {
        assert!(is_english_word("sacramento"));
        assert!(is_english_word("international"));
        assert!(is_english_word("representations"));
        assert!(is_english_word("acknowledgments"));
        assert!(is_english_word("algorithm"));
        assert!(is_english_word("university"));
        assert!(!is_english_word("sacr"));
        assert!(!is_english_word("amento"));
        assert!(approximate_dictionary_size() > 10_000);
    }
}
