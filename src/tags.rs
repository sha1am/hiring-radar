use crate::text::contains_word;

/// What technologies a post is about.
///
/// The radar's text search already lets you type "golang", but typing is a poor
/// fit for scanning: you want to flip between "show me Go" and "show me Go or
/// Rust" without composing queries. That needs the technologies as *data* —
/// extracted once at ingest, stored on the row, and offered as chips.
///
/// A curated list rather than anything learned, for the same reason the
/// gazetteer is: the set of things a backend engineer filters on is small,
/// stable, and full of aliases that no amount of cleverness would guess
/// ("k8s" is Kubernetes, "gcp" is Google Cloud, "postgres" and "psql" and
/// "postgresql" are one thing).
/// (needle, canonical label). Multiple needles map to one label; the label is
/// what gets stored and what the chip shows.
const TECH: &[(&str, &str)] = &[
    // --- languages ---
    ("golang", "Go"),
    ("go lang", "Go"),
    (" go ", "Go"), // bare "go" is too common; handled specially below
    ("rust", "Rust"),
    ("python", "Python"),
    ("java", "Java"),
    ("kotlin", "Kotlin"),
    ("scala", "Scala"),
    ("typescript", "TypeScript"),
    ("javascript", "JavaScript"),
    ("c89", "C"),
    ("c90", "C"),
    ("c99", "C"),
    ("c11", "C"),
    ("c17", "C"),
    ("c23", "C"),
    ("c++", "C++"),
    ("cpp", "C++"),
    ("c++11", "C++"),
    ("c++14", "C++"),
    ("c++17", "C++"),
    ("c++20", "C++"),
    ("c++23", "C++"),
    ("c++26", "C++"),
    ("c#", "C#"),
    ("ruby", "Ruby"),
    ("php", "PHP"),
    ("elixir", "Elixir"),
    ("clojure", "Clojure"),
    // --- runtimes / frameworks ---
    ("node.js", "Node"),
    ("nodejs", "Node"),
    ("django", "Django"),
    // Go's web frameworks, which are also the clearest signal a posting that
    // never writes the word "Golang" is a Go job.
    ("gin", "Gin"),
    ("gorm", "GORM"),
    ("fastapi", "FastAPI"),
    ("flask", "Flask"),
    ("spring boot", "Spring"),
    ("spring", "Spring"),
    ("rails", "Rails"),
    ("react", "React"),
    ("next.js", "Next.js"),
    // --- data ---
    ("postgresql", "Postgres"),
    ("postgres", "Postgres"),
    ("psql", "Postgres"),
    ("mysql", "MySQL"),
    ("mongodb", "MongoDB"),
    ("mongo", "MongoDB"),
    ("cassandra", "Cassandra"),
    ("dynamodb", "DynamoDB"),
    ("redis", "Redis"),
    ("elasticsearch", "Elasticsearch"),
    ("opensearch", "Elasticsearch"),
    ("clickhouse", "ClickHouse"),
    ("snowflake", "Snowflake"),
    ("bigquery", "BigQuery"),
    // --- streaming / pipelines ---
    ("kafka", "Kafka"),
    ("pulsar", "Pulsar"),
    ("rabbitmq", "RabbitMQ"),
    ("airflow", "Airflow"),
    ("spark", "Spark"),
    ("flink", "Flink"),
    // --- infra ---
    ("kubernetes", "Kubernetes"),
    ("k8s", "Kubernetes"),
    ("docker", "Docker"),
    ("terraform", "Terraform"),
    ("ansible", "Ansible"),
    ("aws", "AWS"),
    ("amazon web services", "AWS"),
    ("gcp", "GCP"),
    ("google cloud", "GCP"),
    ("azure", "Azure"),
    ("prometheus", "Prometheus"),
    ("grafana", "Grafana"),
    ("kibana", "Kibana"),
    // --- shapes of work ---
    ("microservices", "Microservices"),
    ("microservice", "Microservices"),
    ("distributed systems", "Distributed systems"),
    ("event driven", "Event-driven"),
    ("event-driven", "Event-driven"),
    ("graphql", "GraphQL"),
    ("grpc", "gRPC"),
    ("rest api", "REST"),
    ("rest apis", "REST"),
    ("sql", "SQL"),
    ("ci/cd", "CI/CD"),
    ("linux", "Linux"),
    ("rbac", "RBAC"),
    ("concurrency", "Concurrency"),
    ("goroutines", "Concurrency"),
    ("multithreading", "Concurrency"),
    ("pandas", "Pandas"),
    ("numpy", "NumPy"),
    ("django rest framework", "DRF"),
    ("drf", "DRF"),
    ("restful", "REST"),
    ("machine learning", "ML"),
    ("deep learning", "ML"),
    ("llm", "LLM"),
    ("genai", "LLM"),
];

/// Bare "go" is a word in English, so it only counts with company: a post that
/// says "go" AND something Go-flavoured. Without this, every "go-getter" and
/// "ready to go" post is tagged Go.
const GO_COMPANIONS: &[&str] = &[
    "golang",
    "goroutine",
    "goroutines",
    "go backend engineer",
    "golang developer",
    "go software engineer",
    "gin",
    "fiber",
    "gorm",
    "go developer",
    "go engineer",
    "go backend",
    "in go",
    "go services",
    "go microservices",
    "of go",
    "with go",
    "using go",
    "go programming",
    "go language",
    "go or other programming languages",
    "go or another programming language",
    "languages such as go",
    "languages like go",
    "go-based",
    "go is required",
    "go required",
    "go experience",
    "production go",
    "go development",
    "go code",
    "go concurrency",
    "go applications",
    "go api",
    "go apis",
];

/// A standalone C needs programming context. A word boundary alone also
/// matches C#, C++, Objective-C, C-level executives and Series C funding.
fn mentions_c(hay: &str) -> bool {
    if hay.trim() == "c" {
        return true;
    }
    // Keep + and # intact when looking for other languages in a list.
    let token = |c: char| !c.is_alphanumeric() && !matches!(c, '+' | '#');
    let neighbor = |word: &str| {
        is_language(word)
            || matches!(
                word,
                "cpp" | "golang" | "assembly" | "linux" | "unix" | "rtos"
            )
            || word.starts_with("c++")
    };
    for (i, _) in hay.match_indices('c') {
        let (before, after) = (&hay[..i], &hay[i + 1..]);
        if before.ends_with(char::is_alphanumeric)
            || after.starts_with(char::is_alphanumeric)
            || after.trim_start().starts_with(['#', '+', '♯'])
        {
            continue;
        }
        let mut left = before.rsplit(token).filter(|w| !w.is_empty());
        let mut right = after.split(token).filter(|w| !w.is_empty());
        let prev = left.next().unwrap_or("");
        let next = right.next().unwrap_or("");
        if [
            "objective",
            "series",
            "vitamin",
            "class",
            "type",
            "grade",
            "plan",
            "hepatitis",
        ]
        .contains(&prev)
            || ["level", "suite", "sharp", "plus"].contains(&next)
        {
            continue;
        }
        if [
            "embedded",
            "ansi",
            "iso",
            "modern",
            "using",
            "in",
            "with",
            "of",
            "writing",
            "proficient",
            "programming",
            "languages",
            "skills",
            "knowledge",
            "strong",
            "engineer",
            "developer",
            "programmer",
            "firmware",
        ]
        .contains(&prev)
            || [
                "engineer",
                "programmer",
                "developer",
                "development",
                "programming",
                "language",
                "code",
                "coding",
                "software",
                "firmware",
                "experience",
                "skills",
                "required",
                "expertise",
                "backend",
                "compiler",
                "drivers",
                "systems",
                "libraries",
                "based",
            ]
            .contains(&next)
            || neighbor(prev)
            || neighbor(next)
            || (matches!(prev, "and" | "or") && left.next().is_some_and(neighbor))
            || (matches!(next, "and" | "or") && right.next().is_some_and(neighbor))
        {
            return true;
        }
    }
    false
}

/// Extract the technologies a post mentions, as canonical labels.
pub fn extract(text: &str) -> Vec<String> {
    let hay = format!(" {} ", text.to_lowercase());
    let mut out: Vec<String> = Vec::new();

    for (needle, label) in TECH {
        // The bare-go entry is a marker for the special case below.
        if *needle == " go " {
            continue;
        }
        if contains_word(&hay, needle) && !out.iter().any(|t| t == label) {
            out.push((*label).to_string());
        }
    }

    if !out.iter().any(|t| t == "C") && mentions_c(&hay) {
        out.push("C".into());
    }

    // Go, carefully.
    if !out.iter().any(|t| t == "Go") {
        let hay = hay
            .replace("ready to go", " ")
            .replace("go to market", " ")
            .replace("go-to", " ")
            .replace("go-getter", " ")
            .replace("go-live", " ");
        let go_word = contains_word(&hay, "go");
        let companion = GO_COMPANIONS.iter().any(|c| contains_word(&hay, c));
        let list_item = hay
            .split([',', '/', '|', '(', ')', ':', ';', '.', '\n', '–', '—', '-'])
            .any(|part| part.trim() == "go");
        // A final list item can include a conjunction ("Python, or Go")
        // or a qualifier ("Java, Go or similar"). Require a neighboring
        // language before accepting the extra words as part of a list.
        let fields = hay.split([',', '/', '|']);
        let language_list = go_word
            && fields.clone().zip(fields.skip(1)).any(|(left, right)| {
                let left = left.split_whitespace().next_back().unwrap_or("");
                let right = right.trim();
                let right = right
                    .strip_prefix("or ")
                    .or_else(|| right.strip_prefix("and "))
                    .unwrap_or(right);
                is_language(left)
                    && (right == "go"
                        || right.starts_with("go.")
                        || right.starts_with("go)")
                        || right.starts_with("go or similar")
                        || right.starts_with("go or equivalent")
                        || right.starts_with("go or other languages"))
            });
        let alongside_tech = go_word
            && out.iter().any(|s| {
                let name = s.to_lowercase();
                ["and", "or", "&"].iter().any(|word| {
                    contains_word(&hay, &format!("go {word} {name}"))
                        || contains_word(&hay, &format!("{name} {word} go"))
                })
            });
        if go_word && (companion || list_item || language_list || alongside_tech) {
            out.push("Go".to_string());
        }
    }

    out.sort();
    out
}

/// Canonicalise a list of requirements a model wrote out.
///
/// Different from `extract` over the joined text, and the difference is Go. The
/// bare-word guard exists because "ready to go" is not a language, but when a
/// model has been asked to list the technologies a posting requires and answers
/// "Go", the context is already established — the guard is protecting against a
/// risk that is not present, and dropping the entry silently costs the most
/// important requirement on the board.
pub fn extract_list(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let whole = item.trim().to_lowercase();
        let found = if matches!(whole.as_str(), "go" | "golang" | "go (golang)" | "go lang") {
            vec!["Go".to_string()]
        } else {
            extract(item)
        };
        for t in found {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    out.sort();
    out
}

/// The labels that name a *language*, as opposed to a database, a cloud or a
/// framework.
///
/// The distinction matters for the stack gate: "this job is Ruby and I write
/// Go" is a real reason to skip a posting, while "this job uses MySQL and I use
/// Postgres" is not — you would learn MySQL on the Monday. So only languages
/// get a vote on whether a post is about your stack at all.
pub const LANGUAGES: &[&str] = &[
    "Go",
    "Rust",
    "Python",
    "Java",
    "Kotlin",
    "Scala",
    "TypeScript",
    "JavaScript",
    "C",
    "C++",
    "C#",
    "Ruby",
    "PHP",
    "Elixir",
    "Clojure",
];

pub fn is_language(label: &str) -> bool {
    LANGUAGES
        .iter()
        .any(|l| l.eq_ignore_ascii_case(label.trim()))
}

/// C and C++ share a search control but remain distinct skills for assessment.
pub const C_GROUP: &str = "C/C++";

pub fn search_languages() -> Vec<&'static str> {
    LANGUAGES
        .iter()
        .copied()
        .filter(|&l| l != "C")
        .map(|l| if l == "C++" { C_GROUP } else { l })
        .collect()
}

pub fn language_matches(selection: &str, tag: &str) -> bool {
    selection.eq_ignore_ascii_case(tag)
        || (selection.eq_ignore_ascii_case(C_GROUP) && matches!(tag, "C" | "C++"))
}

/// An explicit text search can still focus on either language individually.
pub fn language_label(input: &str) -> Option<&'static str> {
    let term = input.trim();
    if term.eq_ignore_ascii_case(C_GROUP) {
        return Some(C_GROUP);
    }
    let term = if term.eq_ignore_ascii_case("Golang") {
        "Go"
    } else {
        term
    };
    LANGUAGES
        .iter()
        .copied()
        .find(|lang| lang.eq_ignore_ascii_case(term))
}

/// Just the languages a post names.
pub fn languages(tags: &[String]) -> Vec<String> {
    tags.iter().filter(|t| is_language(t)).cloned().collect()
}

/// Storage form: comma-delimited with leading and trailing commas, so a SQL
/// `instr(tags, ',Go,')` cannot match "Golang" or "Django" by accident.
pub fn encode(tags: &[String]) -> Option<String> {
    if tags.is_empty() {
        return None;
    }
    Some(format!(",{},", tags.join(",")))
}

/// Back to a list for display.
pub fn decode(stored: &str) -> Vec<String> {
    stored
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The value a SQL `instr` test needs for one tag.
pub fn needle(tag: &str) -> String {
    format!(",{},", tag.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_requires_code_or_language_context() {
        for phrase in [
            "C",
            "C developer",
            "Firmware Engineer (C)",
            "Software Engineer - C",
            "Embedded C",
            "programming in C.",
            "Linux, C and Rust",
            "Skills: Java, C, Python",
            "C/C++",
            "C++ / C",
            "C or C++",
            "ANSI C",
            "C99 firmware",
            "C11 programmer",
        ] {
            assert!(extract(phrase).iter().any(|t| t == "C"), "{phrase}");
        }
        for phrase in [
            "C++17 developer",
            "C# developer",
            "C sharp developer",
            "Objective-C programmer",
            "Objective C developer",
            "C-suite executives",
            "C-level leaders",
            "Series C, Python",
            "hepatitis C",
            "Vitamin C",
            "SOC analyst",
            "Type C driver",
        ] {
            assert!(!extract(phrase).iter().any(|t| t == "C"), "{phrase}");
        }
        assert_eq!(extract("C/C++ programmer"), ["C", "C++"]);
    }

    #[test]
    fn a_model_listing_go_means_the_language() {
        // The bare-word guard is right for prose and wrong for a list of
        // requirements: dropping "Go" from must_have loses the most important
        // entry on the board.
        let items = vec![
            "Go".to_string(),
            "Postgres".to_string(),
            "strong communication".into(),
        ];
        assert_eq!(
            extract_list(&items),
            vec!["Go".to_string(), "Postgres".to_string()]
        );
    }

    #[test]
    fn a_requirement_phrase_still_reads() {
        let items = vec![
            "5+ years of Go".to_string(),
            "experience with Kubernetes".into(),
        ];
        assert_eq!(
            extract_list(&items),
            vec!["Go".to_string(), "Kubernetes".to_string()]
        );
    }

    #[test]
    fn finds_the_obvious_ones() {
        let t =
            extract("We need a backend engineer: Golang, Kafka, PostgreSQL, Kubernetes on AWS.");
        for want in ["Go", "Kafka", "Postgres", "Kubernetes", "AWS"] {
            assert!(t.contains(&want.to_string()), "missing {want} in {t:?}");
        }
    }

    #[test]
    fn collapses_aliases_to_one_label() {
        assert_eq!(extract("k8s and kubernetes"), vec!["Kubernetes"]);
        assert_eq!(extract("postgres, postgresql, psql"), vec!["Postgres"]);
        assert_eq!(extract("nodejs and node.js"), vec!["Node"]);
    }

    /// The failure that makes a Go chip useless: English.
    #[test]
    fn language_lists_and_versioned_cpp_are_recognized() {
        assert_eq!(
            extract("Languages: Go, C++17 / Rust"),
            ["C++", "Go", "Rust"]
        );
        assert!(extract("Engineer for go-to-market teams").is_empty());
        assert!(extract("Cloud engineer ready to go").is_empty());
        assert!(extract("Work with go-to-market teams in go-live support").is_empty());
        assert_eq!(extract("Go-based services"), ["Go"]);
        assert_eq!(extract("Go and Kafka"), ["Go", "Kafka"]);
        assert_eq!(extract("Backend Engineer – Go"), ["Go"]);
        assert_eq!(
            extract("Ready to go and Kubernetes certified"),
            ["Kubernetes"]
        );
        assert!(extract("Engineer working with Go or Rust").contains(&"Go".into()));
    }

    #[test]
    fn go_at_the_end_of_a_language_list_keeps_its_tag() {
        for text in [
            "Programming skills in C, C++, Python, Java, Go or other programming languages",
            "Expertise in Python, Java, or Go.",
            "Use Python, Go or similar languages",
            "Languages like Go, Java and Python",
        ] {
            assert!(extract(text).contains(&"Go".into()), "{text}");
        }
        for text in [
            "Experience with Python, go beyond the basics",
            "Java, go to market",
            "Python, go to the office",
            "Java, ready to go",
        ] {
            assert!(!extract(text).contains(&"Go".into()), "{text}");
        }
    }

    #[test]
    fn bare_go_needs_corroboration() {
        assert!(!extract("ready to go and a real go-getter").contains(&"Go".to_string()));
        assert!(!extract("here we go again").contains(&"Go".to_string()));
        assert!(extract("strong experience in Go and goroutines").contains(&"Go".to_string()));
        assert!(extract("Go developer wanted, gin framework").contains(&"Go".to_string()));
    }

    /// Substring matching would tag Django as Go and Java as JavaScript.
    #[test]
    fn respects_word_boundaries() {
        let t = extract("Django and Java only");
        assert!(t.contains(&"Django".to_string()));
        assert!(t.contains(&"Java".to_string()));
        assert!(!t.contains(&"Go".to_string()));
        assert!(!t.contains(&"JavaScript".to_string()));
    }

    #[test]
    fn keeps_symbol_names_intact() {
        let t = extract("C++ and C# roles");
        assert!(t.contains(&"C++".to_string()));
        assert!(t.contains(&"C#".to_string()));
    }

    #[test]
    fn encoding_cannot_prefix_match() {
        let enc = encode(&["Go".into(), "Kafka".into()]).unwrap();
        assert!(enc.contains(&needle("Go")));
        // The whole point of the delimiters.
        assert!(!encode(&["Golang".into()]).unwrap().contains(&needle("Go")));
    }

    #[test]
    fn nothing_found_is_none_not_empty_string() {
        assert_eq!(encode(&extract("we are hiring a designer")), None);
    }
}
