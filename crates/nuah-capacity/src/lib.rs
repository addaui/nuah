// SPDX-License-Identifier: Apache-2.0
//! What a build does under load (doctrine TEST-03; ADR 0272 to 0275). Three things that are never added up: the Kernel's parts, a whole
//! authorised Operation, and the product over HTTP in a program of its own. The numbers are of one computer, one mix of calls and one
//! moment; they are no promise, and no number of people.

pub mod judge;
pub mod load;
pub mod parts;
pub mod product;
pub mod sustained;
pub mod whole;
