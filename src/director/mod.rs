//! Director pre-pipeline glue — the surface the gamut-director skill writes
//! against before the screenplay / storyboard / velocity stages run.
//!
//! Today this is just the 9-line ad creative brief parser (`brief`). The LLM
//! director (wb-epk3) and reviewer protocol (wb-ds07) will add siblings here.

pub mod brief;
