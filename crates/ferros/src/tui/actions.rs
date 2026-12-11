//! What global keys do when the answer depends on the program's state. One module per group;
//! [`run`] is run control, [`attach`] what differs for an attached process.

pub mod attach;
pub mod run;
