//! Reads the shape of a session log: which fields it has and their types,
//! never what they contain. Keeps a schema of the log formats we know.

mod claude_code;
pub mod draft;
pub mod lines;
pub mod names;
pub mod schema;
pub mod semantic;
pub mod shape;
pub mod versions;
