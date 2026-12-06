// SPDX-License-Identifier: MIT
//
// Names the build's commit in `--version` and `doctor`; see build_commit.rs.
include!("../build_commit.rs");

fn main() {
    emit_build_commit();
}
