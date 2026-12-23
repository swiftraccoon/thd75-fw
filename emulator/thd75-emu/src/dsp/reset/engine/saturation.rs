// Copyright (C) 2026 Swift Raccoon
// SPDX-License-Identifier: GPL-3.0-only

//! CSR.SAT retirement timing, MVC races and compact SSHL selection.

use super::{BASE, CSR_SAT, Cpu, Saturations, Trace};
use anyhow::Result;

fn cpu(words: &[u32]) -> Result<Cpu> {
    let image: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    Cpu::start(
        &image,
        &Trace {
            target: BASE,
            ..Trace::default()
        },
    )
}

fn single(op: u32) -> Result<Cpu> {
    cpu(&[op, 0, 0, 0, 0, 0, 0, 0])
}

const fn multiply_insn(op: u32, dst: u32, src1: u32, src2: u32) -> u32 {
    (dst << 23) | (src2 << 18) | (src1 << 13) | op
}

const fn s2sh(src1: u32, op: u32, reg: u32) -> u32 {
    ((src1 & 7) << 13) | ((op & 3) << 11) | 0x400 | ((reg & 7) << 7) | 0x60 | 0x2
}

const fn ssh5(ucst5: u32, op: u32, reg: u32) -> u32 {
    ((ucst5 & 7) << 13)
        | (((ucst5 >> 3) & 3) << 11)
        | 0x400
        | ((reg & 7) << 7)
        | ((op & 3) << 5)
        | 0x2
}

// MVC .S2 B21, CSR and MVC .S2 CSR, B18.
const MVC_WRITE_CSR: u32 = 0x00d4_03a2;
const MVC_READ_CSR: u32 = 0x0904_03e2;

#[derive(Clone, Copy)]
struct Operand {
    bank: bool,
    reg: u32,
    value: u32,
}

#[derive(Clone, Copy)]
struct DelayCase {
    op: u32,
    operands: &'static [Operand],
    result_issue: usize,
    sat_issue: usize,
    expected: u32,
}

#[derive(Clone, Copy)]
struct PredicateCase {
    op: u32,
    operands: &'static [Operand],
    issues: usize,
}

const DELAY_CASES: &[DelayCase] = &[
    DelayCase {
        op: (3 << 23) | (2 << 18) | (1 << 13) | 0x820,
        operands: &[
            Operand {
                bank: false,
                reg: 1,
                value: 0x4367_71f2,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x5a2e_51a3,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0,
            },
        ],
        result_issue: 1,
        sat_issue: 3,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: (3 << 23) | (2 << 18) | (1 << 13) | 0x278,
        operands: &[
            Operand {
                bank: false,
                reg: 1,
                value: 0x4367_71f2,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x5a2e_51a3,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0,
            },
        ],
        result_issue: 1,
        sat_issue: 3,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: (4 << 23) | (3 << 18) | (16 << 13) | 0x8a0,
        operands: &[
            Operand {
                bank: false,
                reg: 3,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 4,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 5,
                value: 0,
            },
        ],
        result_issue: 1,
        sat_issue: 3,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: 0x0318_8732,
        operands: &[
            Operand {
                bank: true,
                reg: 4,
                value: 31,
            },
            Operand {
                bank: true,
                reg: 6,
                value: 1,
            },
        ],
        result_issue: 3,
        sat_issue: 4,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: (6 << 23) | (6 << 18) | (4 << 13) | 0x6b0,
        operands: &[
            Operand {
                bank: false,
                reg: 4,
                value: (-31_i32).cast_unsigned(),
            },
            Operand {
                bank: false,
                reg: 6,
                value: 1,
            },
        ],
        result_issue: 3,
        sat_issue: 4,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: multiply_insn(0x0d00, 3, 1, 2),
        operands: &[
            Operand {
                bank: false,
                reg: 1,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0,
            },
        ],
        result_issue: 3,
        sat_issue: 4,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: multiply_insn(0x0100, 3, 1, 2),
        operands: &[
            Operand {
                bank: false,
                reg: 1,
                value: 0x8000_0000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x8000_0000,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0,
            },
        ],
        result_issue: 3,
        sat_issue: 4,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: multiply_insn(0x0500, 3, 1, 2),
        operands: &[
            Operand {
                bank: false,
                reg: 1,
                value: 0x8000_0000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0,
            },
        ],
        result_issue: 3,
        sat_issue: 4,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: multiply_insn(0x0900, 3, 1, 2),
        operands: &[
            Operand {
                bank: false,
                reg: 1,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x8000_0000,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0,
            },
        ],
        result_issue: 3,
        sat_issue: 4,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: multiply_insn(0x0070, 8, 5, 6),
        operands: &[
            Operand {
                bank: false,
                reg: 5,
                value: 0x0001_8000,
            },
            Operand {
                bank: false,
                reg: 6,
                value: 0x0002_8000,
            },
            Operand {
                bank: false,
                reg: 8,
                value: 0,
            },
        ],
        result_issue: 5,
        sat_issue: 6,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: (1 << 28) | (8 << 23) | (6 << 18) | (4 << 13) | 0x5b0,
        operands: &[
            Operand {
                bank: false,
                reg: 4,
                value: 0x8000_8000,
            },
            Operand {
                bank: false,
                reg: 5,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 6,
                value: 0x8000_8000,
            },
        ],
        result_issue: 5,
        sat_issue: 6,
        expected: 0x7fff_ffff,
    },
    DelayCase {
        op: (1 << 28) | (8 << 23) | (6 << 18) | (4 << 13) | 0x5f0,
        operands: &[
            Operand {
                bank: false,
                reg: 4,
                value: 0x8000_8000,
            },
            Operand {
                bank: false,
                reg: 5,
                value: 0x8000_8000,
            },
            Operand {
                bank: false,
                reg: 6,
                value: 0x8000_8000,
            },
        ],
        result_issue: 5,
        sat_issue: 6,
        expected: 0x7fff_ffff,
    },
];

const PREDICATE_CASES: &[PredicateCase] = &[
    PredicateCase {
        op: (2 << 28) | (3 << 23) | (2 << 18) | (1 << 13) | 0x820,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 1,
                value: 0x4367_71f2,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x5a2e_51a3,
            },
        ],
        issues: 3,
    },
    PredicateCase {
        op: (2 << 28) | (3 << 23) | (2 << 18) | (1 << 13) | 0x278,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 1,
                value: 0x4367_71f2,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x5a2e_51a3,
            },
        ],
        issues: 3,
    },
    PredicateCase {
        op: (2 << 28) | (4 << 23) | (3 << 18) | (16 << 13) | 0x8a0,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 3,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 4,
                value: 0,
            },
        ],
        issues: 3,
    },
    PredicateCase {
        op: (2 << 28) | 0x0318_8732,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: true,
                reg: 4,
                value: 31,
            },
            Operand {
                bank: true,
                reg: 6,
                value: 1,
            },
        ],
        issues: 4,
    },
    PredicateCase {
        op: (2 << 28) | (6 << 23) | (6 << 18) | (4 << 13) | 0x6b0,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 4,
                value: (-31_i32).cast_unsigned(),
            },
            Operand {
                bank: false,
                reg: 6,
                value: 1,
            },
        ],
        issues: 4,
    },
    PredicateCase {
        op: (2 << 28) | multiply_insn(0x0d00, 3, 1, 2),
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 1,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x0000_8000,
            },
        ],
        issues: 4,
    },
    PredicateCase {
        op: (2 << 28) | multiply_insn(0x0100, 3, 1, 2),
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 1,
                value: 0x8000_0000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x8000_0000,
            },
        ],
        issues: 4,
    },
    PredicateCase {
        op: (2 << 28) | multiply_insn(0x0500, 3, 1, 2),
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 1,
                value: 0x8000_0000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x0000_8000,
            },
        ],
        issues: 4,
    },
    PredicateCase {
        op: (2 << 28) | multiply_insn(0x0900, 3, 1, 2),
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 1,
                value: 0x0000_8000,
            },
            Operand {
                bank: false,
                reg: 2,
                value: 0x8000_0000,
            },
        ],
        issues: 4,
    },
    PredicateCase {
        op: (2 << 28) | multiply_insn(0x0070, 8, 5, 6),
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 5,
                value: 0x0001_8000,
            },
            Operand {
                bank: false,
                reg: 6,
                value: 0x0002_8000,
            },
        ],
        issues: 6,
    },
    PredicateCase {
        op: (2 << 28) | (8 << 23) | (6 << 18) | (4 << 13) | 0x5b0,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 4,
                value: 0x8000_8000,
            },
            Operand {
                bank: false,
                reg: 5,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 6,
                value: 0x8000_8000,
            },
        ],
        issues: 6,
    },
    PredicateCase {
        op: (2 << 28) | (8 << 23) | (6 << 18) | (4 << 13) | 0x5f0,
        operands: &[
            Operand {
                bank: true,
                reg: 0,
                value: 0,
            },
            Operand {
                bank: false,
                reg: 4,
                value: 0x8000_8000,
            },
            Operand {
                bank: false,
                reg: 5,
                value: 0x8000_8000,
            },
            Operand {
                bank: false,
                reg: 6,
                value: 0x8000_8000,
            },
        ],
        issues: 6,
    },
];

#[test]
fn saturating_wide_ops_delay_sat_one_cycle_after_their_result()
-> Result<(), Box<dyn std::error::Error>> {
    // A single-cycle result commits on the first issue; a delayed .M
    // result retires at the start of the following issue. SAT is one
    // full cycle later, so it becomes visible one issue after that.
    for &DelayCase {
        op,
        operands,
        result_issue,
        sat_issue,
        expected,
    } in DELAY_CASES
    {
        let mut dsp = single(op)?;
        dsp.regs.csr = 0;
        for &Operand { bank, reg, value } in operands {
            dsp.regs.write(bank, reg, value)?;
        }
        for issue in 1..=sat_issue {
            dsp.issue()?;
            if issue < result_issue {
                assert_eq!(
                    dsp.regs.csr & CSR_SAT,
                    0,
                    "op {op:#010x} set SAT before its result at issue {issue}"
                );
            }
            if issue == result_issue {
                assert_eq!(
                    dsp.regs.read(op & 2 != 0, op >> 23 & 31)?,
                    expected,
                    "op {op:#010x} result at issue {issue}"
                );
                assert_eq!(
                    dsp.regs.csr & CSR_SAT,
                    0,
                    "op {op:#010x} set SAT with its result at issue {issue}"
                );
            }
            if issue < sat_issue {
                assert_eq!(
                    dsp.regs.csr & CSR_SAT,
                    0,
                    "op {op:#010x} set SAT early at issue {issue}"
                );
            }
        }
        assert_eq!(
            dsp.regs.csr & CSR_SAT,
            CSR_SAT,
            "op {op:#010x} did not set SAT at issue {sat_issue}"
        );
    }
    Ok(())
}

#[test]
fn predicated_off_saturating_ops_leave_sat_clear() -> Result<(), Box<dyn std::error::Error>> {
    for &PredicateCase {
        op,
        operands,
        issues,
    } in PREDICATE_CASES
    {
        let mut dsp = single(op)?;
        dsp.regs.csr = 0;
        for &Operand { bank, reg, value } in operands {
            dsp.regs.write(bank, reg, value)?;
        }
        for _ in 0..issues {
            dsp.issue()?;
        }
        assert_eq!(
            dsp.regs.csr & CSR_SAT,
            0,
            "predicated-off op {op:#010x} set SAT"
        );
    }
    Ok(())
}

#[test]
fn mvc_clear_races_sat_and_cannot_set_it() -> Result<(), Box<dyn std::error::Error>> {
    let sadd = (3 << 23) | (2 << 18) | (1 << 13) | 0x820;
    // SADD then MVC clear in the next issue cycle: the SAT set and the
    // clear land on the same cycle, so the functional-unit set wins.
    let mut dsp = cpu(&[sadd, MVC_WRITE_CSR, 0, 0, 0, 0, 0, 0])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 1, 0x4367_71f2)?;
    dsp.regs.write(false, 2, 0x5a2e_51a3)?;
    dsp.regs.write(true, 21, 0)?;
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "SADD set SAT on issue");
    dsp.issue()?;
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        0,
        "same-cycle MVC clear was applied before SAT retirement"
    );
    dsp.issue()?;
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        CSR_SAT,
        "same-cycle MVC clear beat the SAT set"
    );

    // One NOP gap later, the SAT set is already visible and the MVC
    // clear removes it.
    let mut dsp = cpu(&[sadd, 0, MVC_WRITE_CSR, 0, 0, 0, 0, 0])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 1, 0x4367_71f2)?;
    dsp.regs.write(false, 2, 0x5a2e_51a3)?;
    dsp.regs.write(true, 21, 0)?;
    for _ in 0..3 {
        dsp.issue()?;
    }
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        0,
        "MVC clear after the SAT set did not clear it"
    );

    // A NOP wait advances the clock across the SAT deadline, so the
    // following MVC clear sees and clears the retired bit.
    let mut dsp = cpu(&[sadd, 1 << 13, MVC_WRITE_CSR, 0, 0, 0, 0, 0])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 1, 0x4367_71f2)?;
    dsp.regs.write(false, 2, 0x5a2e_51a3)?;
    dsp.regs.write(true, 21, 0)?;
    for _ in 0..3 {
        dsp.issue()?;
    }
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        0,
        "NOP gap did not let MVC clear the SAT set"
    );

    // MVC can clear SAT but cannot set it.
    for (initial, value, expected) in [
        (0_u32, CSR_SAT, 0_u32),
        (CSR_SAT, CSR_SAT, CSR_SAT),
        (CSR_SAT, 0, 0),
    ] {
        let mut dsp = single(MVC_WRITE_CSR)?;
        dsp.regs.csr = initial;
        dsp.regs.write(true, 21, value)?;
        dsp.issue()?;
        assert_eq!(
            dsp.regs.csr & CSR_SAT,
            expected,
            "MVC CSR write {value:#x} from {initial:#x}"
        );
    }

    // MVC reads observe SAT only after its retirement cycle.
    let mut dsp = cpu(&[sadd, MVC_READ_CSR, MVC_READ_CSR, 0, 0, 0, 0, 0])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 1, 0x4367_71f2)?;
    dsp.regs.write(false, 2, 0x5a2e_51a3)?;
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!(
        dsp.regs.read(true, 18)? & CSR_SAT,
        0,
        "MVC read saw SAT before retirement"
    );
    dsp.issue()?;
    assert_eq!(
        dsp.regs.read(true, 18)? & CSR_SAT,
        CSR_SAT,
        "MVC read missed retired SAT"
    );
    Ok(())
}

#[test]
fn parallel_issue_keeps_saturation_deadlines_ordered() -> Result<(), Box<dyn std::error::Error>> {
    let smpy = multiply_insn(0x0d00, 3, 1, 2);
    let sadd = (5 << 23) | (6 << 18) | (4 << 13) | 0x820;
    // SMPY (SAT at +3) is encoded first, SADD (SAT at +2) second.
    let mut dsp = cpu(&[smpy | 1, sadd, 0, MVC_WRITE_CSR, 0, 0, 0, 0])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 1, 0x0000_8000)?;
    dsp.regs.write(false, 2, 0x0000_8000)?;
    dsp.regs.write(false, 4, 0x4367_71f2)?;
    dsp.regs.write(false, 6, 0x5a2e_51a3)?;
    dsp.regs.write(true, 21, 0)?;
    dsp.issue()?;
    let due: Vec<_> = dsp.saturations.ordered.iter().copied().collect();
    assert_eq!(due, [2, 3], "parallel saturation deadlines were reordered");
    assert_eq!(dsp.saturations.len(), 2, "parallel saturation count");
    // A clear at +2 removes the SADD set; the later SMPY set survives.
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        0,
        "MVC clear did not remove the earlier parallel saturation"
    );
    dsp.issue()?;
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        CSR_SAT,
        "later parallel saturation did not survive the clear"
    );
    Ok(())
}

#[test]
fn saturation_queue_is_bounded_and_stable_for_equal_deadlines()
-> Result<(), Box<dyn std::error::Error>> {
    let mut queue = Saturations::default();
    for due in [5_u32, 3, 5, 4] {
        queue.push_back(due)?;
    }
    let ordered: Vec<_> = queue.ordered.iter().copied().collect();
    assert_eq!(ordered, [3, 4, 5, 5], "saturation queue order");
    for _ in 4..Saturations::LIMIT {
        queue.push_back(1)?;
    }
    assert!(
        queue.push_back(1).is_err(),
        "saturation queue accepted an unbounded entry"
    );
    Ok(())
}

#[test]
fn snapshot_clone_preserves_pending_saturation() -> Result<(), Box<dyn std::error::Error>> {
    let sadd = (3 << 23) | (2 << 18) | (1 << 13) | 0x820;
    let mut original = single(sadd)?;
    original.regs.csr = 0;
    original.regs.write(false, 1, 0x4367_71f2)?;
    original.regs.write(false, 2, 0x5a2e_51a3)?;
    original.issue()?;
    assert_eq!(original.saturations.len(), 1, "pending saturation");
    let mut clone = original.clone();
    for _ in 0..2 {
        clone.issue()?;
    }
    assert_eq!(
        clone.regs.csr & CSR_SAT,
        CSR_SAT,
        "clone lost the pending saturation"
    );
    assert_eq!(original.saturations.len(), 1, "clone drained original");
    assert_eq!(original.regs.csr & CSR_SAT, 0, "original SAT changed");
    for _ in 0..2 {
        original.issue()?;
    }
    assert_eq!(
        original.regs.csr & CSR_SAT,
        CSR_SAT,
        "original lost the pending saturation"
    );
    Ok(())
}

#[test]
fn sat_is_sticky_until_mvc_clear_and_survives_nops() -> Result<(), Box<dyn std::error::Error>> {
    let sadd = (3 << 23) | (2 << 18) | (1 << 13) | 0x820;
    let mpy = multiply_insn(0x0c80, 5, 4, 6);
    let mut dsp = cpu(&[sadd, 0, 0, 0, 0, MVC_WRITE_CSR, mpy, 0])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 1, 0x4367_71f2)?;
    dsp.regs.write(false, 2, 0x5a2e_51a3)?;
    dsp.regs.write(true, 21, 0)?;
    dsp.regs.write(false, 4, 3)?;
    dsp.regs.write(false, 6, 4)?;
    for _ in 0..5 {
        dsp.issue()?;
    }
    assert_eq!(
        dsp.regs.csr & CSR_SAT,
        CSR_SAT,
        "SAT did not stay sticky across NOPs"
    );
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "MVC did not clear SAT");
    dsp.issue()?;
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "non-saturating MPY set SAT");
    Ok(())
}

#[test]
fn s2sh_sshl_sets_sat_and_other_forms_do_not() -> Result<(), Box<dyn std::error::Error>> {
    // S2sh SSHL (Figure F-26, op 11) is reachable with SAT=0.
    let op = s2sh(3, 3, 4);
    let header = 0xe020_0000;
    let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, header])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 3, 6)?;
    dsp.regs.write(false, 4, 0x4719_1925)?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 4)?, 0x7fff_ffff, "S2sh SSHL result");
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "S2sh SSHL set SAT early");
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "S2sh SSHL set SAT early");
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, CSR_SAT, "S2sh SSHL SAT");

    // Non-saturating S2sh forms must not set SAT.
    for (op, amount, value, expected) in [
        (s2sh(3, 0, 4), 4, 0x81_u32, 0x810_u32),
        (s2sh(3, 1, 4), 4, 0x8000_0000, 0xf800_0000),
        (s2sh(3, 2, 4), 4, 0x8000_0000, 0x0800_0000),
        (s2sh(3, 3, 4), 4, 0x81, 0x810),
        (s2sh(3, 3, 4), 32, 0, 0),
    ] {
        let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, header])?;
        dsp.regs.csr = 0;
        dsp.regs.write(false, 3, amount)?;
        dsp.regs.write(false, 4, value)?;
        for _ in 0..3 {
            dsp.issue()?;
        }
        assert_eq!(
            dsp.regs.read(false, 4)?,
            expected,
            "S2sh op {op:#06x} amount {amount}"
        );
        assert_eq!(
            dsp.regs.csr & CSR_SAT,
            0,
            "non-saturating S2sh op {op:#06x} set SAT"
        );
    }

    // S2sh SSHL with a shift count of 32 saturates non-zero inputs.
    for (value, expected) in [
        (1_u32, i32::MAX.cast_unsigned()),
        ((-1_i32).cast_unsigned(), i32::MIN.cast_unsigned()),
    ] {
        let mut dsp = cpu(&[s2sh(3, 3, 4), 0, 0, 0, 0, 0, 0, header])?;
        dsp.regs.csr = 0;
        dsp.regs.write(false, 3, 32)?;
        dsp.regs.write(false, 4, value)?;
        for _ in 0..3 {
            dsp.issue()?;
        }
        assert_eq!(
            dsp.regs.read(false, 4)?,
            expected,
            "S2sh SSHL amount 32 value {value:#x}"
        );
        assert_eq!(
            dsp.regs.csr & CSR_SAT,
            CSR_SAT,
            "S2sh SSHL amount 32 did not set SAT"
        );
    }
    Ok(())
}

#[test]
fn ssh5_sshl_requires_sat_expansion_and_sets_sat() -> Result<(), Box<dyn std::error::Error>> {
    let header = 0xe020_0000;
    // Ssh5 op 10 is SHRU when header SAT=0 and SSHL when SAT=1.
    let shr = ssh5(16, 2, 4);
    let mut dsp = cpu(&[shr, 0, 0, 0, 0, 0, 0, header])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 4, 0x8000_0000)?;
    for _ in 0..3 {
        dsp.issue()?;
    }
    assert_eq!(dsp.regs.read(false, 4)?, 0x0000_8000, "Ssh5 SHRU");
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "Ssh5 SHRU set SAT");

    let sshl = ssh5(16, 2, 4);
    let zero_shift = ssh5(0, 0, 5);
    let mut dsp = cpu(&[(zero_shift << 16) | sshl, 0, 0, 0, 0, 0, 0, 0xe020_4000])?;
    dsp.regs.csr = 0;
    dsp.regs.write(false, 4, 0x0000_8000)?;
    dsp.issue()?;
    assert_eq!(dsp.regs.read(false, 4)?, 0x7fff_ffff, "Ssh5 SSHL result");
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "Ssh5 SSHL set SAT early");
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, 0, "Ssh5 SSHL set SAT early");
    dsp.issue()?;
    assert_eq!(dsp.regs.csr & CSR_SAT, CSR_SAT, "Ssh5 SSHL SAT");

    // Ssh5 SHL/SHR and S2sh SHL/SHR stay non-saturating.
    for (op, header, value, expected) in [
        (ssh5(7, 0, 4), header, 0x81_u32, 0x81_u32 << 7),
        (ssh5(7, 1, 4), header, 0x8000_0000, 0xff00_0000),
        (s2sh(3, 0, 4), header, 0x81, 0x810),
        (s2sh(3, 1, 4), header, 0x8000_0000, 0xf800_0000),
    ] {
        let mut dsp = cpu(&[op, 0, 0, 0, 0, 0, 0, header])?;
        dsp.regs.csr = 0;
        dsp.regs.write(false, 3, 4)?;
        dsp.regs.write(false, 4, value)?;
        for _ in 0..3 {
            dsp.issue()?;
        }
        assert_eq!(
            dsp.regs.read(false, 4)?,
            expected,
            "compact shift op {op:#06x}"
        );
        assert_eq!(
            dsp.regs.csr & CSR_SAT,
            0,
            "compact shift op {op:#06x} set SAT"
        );
    }
    Ok(())
}
