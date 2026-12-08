// `from` on a struct bridges every source its payload is `From` of, so a
// concrete `classify_from(..)` bridge beside it would overlap (E0119). The
// derive says so instead of letting the overlap surface.
#[derive(Debug, errlanes::Classify)]
#[classify(fatal(Invariant), from, classify_from(std::num::ParseIntError))]
#[error("stored value is corrupt")]
struct Stored(#[source] std::io::Error);

impl From<std::num::ParseIntError> for Stored {
    fn from(_: std::num::ParseIntError) -> Self {
        Stored(std::io::Error::other("x"))
    }
}

fn main() {}
