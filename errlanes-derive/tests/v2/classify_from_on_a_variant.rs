// `classify_from(..)` names the sources of the whole type's hand-written
// `From` impls, so it belongs on the type, not on one variant.
#[derive(Debug, errlanes::Rejection)]
#[rejection(code = "CONSTRAINT")]
#[error("constraint violated")]
struct ConstraintViolation;

#[derive(Debug, errlanes::Classify)]
enum DbWrite {
    #[classify(delegate, classify_from(std::io::Error))]
    Constraint(ConstraintViolation),
    #[classify(fatal(CorruptState))]
    Other(std::io::Error),
}

fn main() {}
