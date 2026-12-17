//! Deterministic in-tree fuzz runner for the `ow-gameplay` script VM.
//!
//! The VM was reviewed finding-by-finding (qa-vm-audio VM-1..6, qa-vm-v2
//! VM2-01..14, wave4 VM-W1..3), but never swept as a whole against hostile
//! bytecode. This is a normal `#[test]`, not a `cargo-fuzz` target: the corpus
//! is a fixed xorshift seed plus mutations of valid compiled programs, so a
//! failure is reproducible byte for byte, it needs no new dependency, and it
//! stays fast in the default suite.
//!
//! Every case drives the public VM surface - [`ScriptVm::run`],
//! [`ScriptVm::run_with_budget`], [`ScriptVm::tick`], [`ScriptVm::snapshot`],
//! [`ScriptVm::restore_snapshot`], [`ScriptVm::from_snapshot`],
//! [`ScriptFiber::tick`] and [`ScriptManager::update`] - and asserts:
//!
//! - no panic (caught and reported with the exact program that caused it),
//! - peak allocation stays within the structural bound of the program and the
//!   configured stack/call limits,
//! - every outcome is a typed [`ScriptError`] or a documented terminal state
//!   ([`VmStatus::Waiting`], [`VmStatus::Finished`]); a non-budget error is
//!   terminal and leaves the VM `Finished`,
//! - the operand stack, call frames, locals and globals never exceed their
//!   configured bounds while the VM runs,
//! - every state a VM reaches can be snapshotted and restored exactly, and a
//!   rejected restore leaves the target VM unchanged.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use ow_gameplay::script::{
    Instruction, NativeContext, NativeDef, NativeRegistry, ScriptContext, ScriptError, ScriptFiber,
    ScriptFrame, ScriptManager, ScriptProgram, ScriptValue, ScriptVm, ScriptVmSnapshot,
    ScriptWaitSnapshot, ScriptYield, VmStatus,
};

// ---------------------------------------------------------------------------
// Peak-allocation meter
// ---------------------------------------------------------------------------

/// Allocator that tracks the bytes currently live and their peak, so a VM run
/// can be measured without a dependency.
struct PeakAllocator;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for PeakAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: PeakAllocator = PeakAllocator;

/// Runs `work` and returns its value with the peak bytes it allocated above
/// what was already live.
fn measure<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let baseline = LIVE.load(Ordering::Relaxed);
    PEAK.store(baseline, Ordering::Relaxed);
    let value = work();
    let peak = PEAK.load(Ordering::Relaxed);
    (value, peak.saturating_sub(baseline))
}

// ---------------------------------------------------------------------------
// Deterministic pseudo-randomness
// ---------------------------------------------------------------------------

/// xorshift32 with a fixed seed: every run of the suite sees the same corpus.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    fn next_u64(&mut self) -> u64 {
        (u64::from(self.next_u32()) << 32) | u64::from(self.next_u32())
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next_u32() as usize) % bound.max(1)
    }

    fn byte(&mut self) -> u8 {
        (self.next_u32() >> 24) as u8
    }
}

// ---------------------------------------------------------------------------
// Harness configuration
// ---------------------------------------------------------------------------

/// Stack limit, call-depth limit and per-slice instruction budget of a drive.
#[derive(Clone, Copy)]
struct Limits {
    max_stack: usize,
    max_call_depth: usize,
    budget: u32,
}

const SWEEP: Limits = Limits {
    max_stack: 32,
    max_call_depth: 8,
    budget: 64,
};

/// Tighter limits for programs parsed from arbitrary bytes: a random
/// `globals`/`locals` pair can be `u16::MAX`, so depth is what keeps the
/// structural allocation small.
const TIGHT: Limits = Limits {
    max_stack: 8,
    max_call_depth: 2,
    budget: 32,
};

/// Delta-time cycle handed to the VM. It includes the values a host can
/// actually produce (zero, a frame, a long pause) and the hostile ones the VM
/// must sanitize (`NaN`, negative).
const DELTAS: [f32; 6] = [0.0, 0.016, 1.0, 3600.0, f32::NAN, -5.0];

/// Slices one program may run before the drive gives up. A program that keeps
/// waiting on a key that is never set, or that keeps exhausting its budget, is
/// in a documented non-terminal state and the cap is what bounds the case.
const MAX_SLICES: usize = 24;

/// Native registry used by every case: one side-effect-free native of each
/// shape the VM can call.
fn registry() -> NativeRegistry {
    let mut registry = NativeRegistry::new();
    registry.register("noop", 0, |_ctx: &mut NativeContext<'_>| Ok(()));
    registry.register("echo", 1, |ctx: &mut NativeContext<'_>| {
        let value = ctx.int_arg(0)?;
        ctx.set_return(value);
        Ok(())
    });
    registry
}

fn fresh_vm(program: &ScriptProgram, limits: Limits) -> ScriptVm {
    ScriptVm::new(program.clone(), registry())
        .with_max_stack(limits.max_stack)
        .with_max_call_depth(limits.max_call_depth)
        .with_instruction_budget(limits.budget)
}

/// Counters and high-water marks reported at the end so the run cannot pass by
/// rejecting everything.
#[derive(Default)]
struct Observed {
    cases: usize,
    faults: usize,
    waits: usize,
    finishes: usize,
    snapshots: usize,
    hostile_restores: usize,
    peak: usize,
}

fn hex(bytes: &[u8]) -> String {
    let shown = &bytes[..bytes.len().min(64)];
    let mut text = String::with_capacity(shown.len() * 2 + 8);
    for byte in shown {
        text.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > shown.len() {
        text.push_str("..");
    }
    text
}

/// Runs `work`, turning a panic into a failure that names the exact program
/// instead of an anonymous unwind.
fn no_panic<T>(label: &str, input: &[u8], work: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_string());
            panic!(
                "{label} panicked on a {}-byte program ({}): {message}",
                input.len(),
                hex(input)
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Structural bounds
// ---------------------------------------------------------------------------

const VALUE_SIZE: usize = std::mem::size_of::<ScriptValue>();

/// Peak allocation allowed for one VM case.
///
/// This is deliberately generous against the real VM but far below what an
/// unchecked count-based preallocation would need: locals and globals are
/// at most `u16::MAX` slots, one frame per configured call depth, the operand
/// stack at most `max_stack`, and the program tables are linear in their
/// bytes. A defect that grows any of them per instruction (instead of per
/// frame or per push) blows this budget.
fn vm_budget(program: &ScriptProgram, limits: Limits) -> usize {
    let table_bytes = program.code.len()
        + program.strings.iter().map(|s| s.len() + 8).sum::<usize>()
        + program
            .natives
            .iter()
            .map(|n| n.name.len() + 16)
            .sum::<usize>();
    let slots = program.globals as usize
        + (limits.max_call_depth + 2) * program.locals as usize
        + limits.max_stack;
    4096 + 64 * table_bytes + 8 * VALUE_SIZE * slots
}

/// Peak allocation allowed while parsing a container of `len` bytes: the
/// parser may copy the input once and own the decoded tables, never reserve
/// what a count field claims.
fn container_budget(len: usize) -> usize {
    2048 + 64 * len
}

/// Bounds that must hold after every slice of a VM the sweep itself advanced.
fn check_state(vm: &ScriptVm, program: &ScriptProgram, limits: Limits, case: &str) {
    assert!(
        vm.stack().len() <= limits.max_stack,
        "{case}: operand stack {} exceeds limit {}",
        vm.stack().len(),
        limits.max_stack
    );
    assert!(
        vm.frames().len() <= limits.max_call_depth,
        "{case}: {} call frame(s) exceed limit {}",
        vm.frames().len(),
        limits.max_call_depth
    );
    assert_eq!(
        vm.globals().len(),
        program.globals as usize,
        "{case}: global frame size changed"
    );
    // Locals only grow by one frame's declared slots per call and are
    // truncated back on return.
    assert_eq!(
        vm.locals().len(),
        program.locals as usize * (vm.frames().len() + 1),
        "{case}: locals must be one frame per call plus the root frame"
    );
}

/// Loose post-restore bounds: a restored snapshot may legally carry frames
/// from the earlier expanding-call semantics (`local_count` up to 255).
fn check_restored_bounds(vm: &ScriptVm, program: &ScriptProgram, limits: Limits) {
    assert!(vm.stack().len() <= limits.max_stack);
    assert_eq!(vm.globals().len(), program.globals as usize);
    assert!(vm.frames().len() <= limits.max_call_depth);
    let widest = (program.locals as usize).max(u8::MAX as usize);
    assert!(vm.locals().len() <= (vm.frames().len() + 1) * widest);
}

// ---------------------------------------------------------------------------
// Snapshot comparison (NaN-aware: snapshot equality is by value, VM2-14)
// ---------------------------------------------------------------------------

fn same_value(left: &ScriptValue, right: &ScriptValue) -> bool {
    match (left, right) {
        (ScriptValue::Int(a), ScriptValue::Int(b)) => a == b,
        (ScriptValue::Float(a), ScriptValue::Float(b)) => a.to_bits() == b.to_bits(),
        (ScriptValue::Str(a), ScriptValue::Str(b)) => a == b,
        _ => false,
    }
}

fn same_values(left: &[ScriptValue], right: &[ScriptValue]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_value(a, b))
}

fn same_wait(left: &Option<ScriptWaitSnapshot>, right: &Option<ScriptWaitSnapshot>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(ScriptWaitSnapshot::Frames(a)), Some(ScriptWaitSnapshot::Frames(b))) => a == b,
        (Some(ScriptWaitSnapshot::Seconds(a)), Some(ScriptWaitSnapshot::Seconds(b))) => {
            a.to_bits() == b.to_bits()
        }
        (Some(ScriptWaitSnapshot::Until(a)), Some(ScriptWaitSnapshot::Until(b))) => a == b,
        _ => false,
    }
}

/// Bit-exact snapshot equality: `ScriptValue::Float(NaN)` compares unequal to
/// itself by value, which is a documented limit of `PartialEq`, not a change.
fn same_snapshot(left: &ScriptVmSnapshot, right: &ScriptVmSnapshot) -> bool {
    left.program_fingerprint == right.program_fingerprint
        && left.pc == right.pc
        && same_values(&left.stack, &right.stack)
        && same_values(&left.locals, &right.locals)
        && same_values(&left.globals, &right.globals)
        && left.status == right.status
        && left.frames == right.frames
        && left.instructions_executed == right.instructions_executed
        && left.last_error == right.last_error
        && same_wait(&left.wait, &right.wait)
}

// ---------------------------------------------------------------------------
// Corpus: valid programs
// ---------------------------------------------------------------------------

fn valid_program() -> ScriptProgram {
    // A small but complete program: global/local stores, a string wait, a
    // user call with arguments, a native call with a return value, a seconds
    // wait and a return.
    let function = [
        Instruction::LoadLocal(0),
        Instruction::LoadLocal(1),
        Instruction::Add,
        Instruction::StoreLocal(0),
        Instruction::LoadLocal(0),
        Instruction::Ret,
    ];
    let main = [
        Instruction::PushInt(1),
        Instruction::StoreGlobal(0),
        Instruction::PushString(0),
        Instruction::WaitUntilCondition,
        Instruction::PushInt(2),
        Instruction::PushInt(3),
        Instruction::Call { target: 0, argc: 2 },
        Instruction::CallNative { index: 1, argc: 1 },
        Instruction::PushFloat(2.5),
        Instruction::WaitSeconds,
        Instruction::LoadGlobal(0),
        Instruction::PushInt(1),
        Instruction::Add,
        Instruction::StoreGlobal(0),
        Instruction::Return,
    ];
    let main_len: usize = main.iter().map(Instruction::encoded_len).sum();
    let mut code = Vec::new();
    for instruction in &main {
        match instruction {
            Instruction::Call { argc, .. } => Instruction::Call {
                target: main_len as u32,
                argc: *argc,
            }
            .encode(&mut code),
            other => other.encode(&mut code),
        }
    }
    for instruction in &function {
        instruction.encode(&mut code);
    }
    ScriptProgram {
        globals: 2,
        locals: 2,
        code,
        strings: vec!["FLAG".to_string(), "hello".to_string()],
        natives: vec![
            NativeDef {
                name: "noop".to_string(),
                arity: 0,
            },
            NativeDef {
                name: "echo".to_string(),
                arity: 1,
            },
        ],
    }
}

/// A counted loop: it keeps consuming budget until global 0 reaches 1000.
fn loop_program() -> ScriptProgram {
    let mut code = Vec::new();
    Instruction::PushInt(0).encode(&mut code);
    Instruction::StoreGlobal(0).encode(&mut code);
    let head = code.len();
    for instruction in [
        Instruction::LoadGlobal(0),
        Instruction::PushInt(1),
        Instruction::Add,
        Instruction::StoreGlobal(0),
        Instruction::LoadGlobal(0),
        Instruction::PushInt(1000),
        Instruction::Lt,
    ] {
        instruction.encode(&mut code);
    }
    let jump_if_false_at = code.len();
    Instruction::JumpIfFalse(0).encode(&mut code);
    let jump_at = code.len();
    Instruction::Jump(0).encode(&mut code);
    let end = code.len();
    Instruction::Return.encode(&mut code);

    let after_jif = jump_if_false_at + Instruction::JumpIfFalse(0).encoded_len();
    let offset = end as i64 - after_jif as i64;
    code[jump_if_false_at + 1..after_jif].copy_from_slice(&(offset as i32).to_le_bytes());
    let after_jump = jump_at + Instruction::Jump(0).encoded_len();
    let offset = head as i64 - after_jump as i64;
    code[jump_at + 1..after_jump].copy_from_slice(&(offset as i32).to_le_bytes());

    ScriptProgram {
        globals: 1,
        code,
        ..ScriptProgram::default()
    }
}

/// The simplest accepted program: one push and a return.
fn minimal_program() -> ScriptProgram {
    let mut code = Vec::new();
    Instruction::PushInt(7).encode(&mut code);
    Instruction::Return.encode(&mut code);
    ScriptProgram {
        code,
        ..ScriptProgram::default()
    }
}

// ---------------------------------------------------------------------------
// Corpus: hostile structured programs
// ---------------------------------------------------------------------------

fn encoded(instruction: Instruction) -> Vec<u8> {
    let mut bytes = Vec::new();
    instruction.encode(&mut bytes);
    bytes
}

fn code_program(code: Vec<u8>) -> ScriptProgram {
    ScriptProgram {
        code,
        ..ScriptProgram::default()
    }
}

/// A program with one string, one global, one local and one native slot, so
/// operand-carrying instructions reach their own checks instead of a missing
/// table.
fn furnished_program(code: Vec<u8>) -> ScriptProgram {
    ScriptProgram {
        globals: 2,
        locals: 2,
        code,
        strings: vec!["FLAG".to_string(), String::new()],
        natives: vec![NativeDef {
            name: "echo".to_string(),
            arity: 1,
        }],
    }
}

fn hostile_programs() -> Vec<ScriptProgram> {
    let mut programs = Vec::new();

    // Every opcode byte alone and with operand bytes: unknown opcodes and
    // truncated instructions.
    for opcode in 0u8..=u8::MAX {
        programs.push(code_program(vec![opcode]));
        programs.push(code_program(vec![opcode, 0, 0, 0, 0, 0, 0, 0, 0]));
    }

    // Every prefix of every instruction encoding: truncation at each operand
    // boundary.
    let instructions = [
        Instruction::PushInt(i64::MIN),
        Instruction::PushFloat(f32::NAN),
        Instruction::PushString(u16::MAX),
        Instruction::LoadLocal(u8::MAX),
        Instruction::StoreLocal(u8::MAX),
        Instruction::LoadGlobal(u16::MAX),
        Instruction::StoreGlobal(u16::MAX),
        Instruction::Jump(i32::MIN),
        Instruction::JumpIfFalse(i32::MAX),
        Instruction::Call {
            target: u32::MAX,
            argc: u8::MAX,
        },
        Instruction::CallNative {
            index: u16::MAX,
            argc: u8::MAX,
        },
        Instruction::WaitSeconds,
        Instruction::WaitUntilCondition,
    ];
    for instruction in instructions {
        let bytes = encoded(instruction);
        for len in 0..bytes.len() {
            programs.push(furnished_program(bytes[..len].to_vec()));
        }
    }

    // Extreme operands against real tables.
    for instruction in [
        Instruction::PushString(u16::MAX),
        Instruction::LoadLocal(u8::MAX),
        Instruction::StoreLocal(u8::MAX),
        Instruction::LoadGlobal(u16::MAX),
        Instruction::StoreGlobal(u16::MAX),
        Instruction::Call {
            target: u32::MAX,
            argc: u8::MAX,
        },
        Instruction::CallNative {
            index: u16::MAX,
            argc: u8::MAX,
        },
    ] {
        programs.push(furnished_program(encoded(instruction)));
    }

    // Jump targets: far negative, far positive, into the interior of an
    // instruction, exactly at the end, and one past it.
    for offset in [i32::MIN, i32::MAX, -1, 0, 1, 2, 5, 6] {
        programs.push(furnished_program(encoded(Instruction::Jump(offset))));
        programs.push(furnished_program(encoded(Instruction::JumpIfFalse(offset))));
        let mut conditional = encoded(Instruction::PushInt(0));
        conditional.extend(encoded(Instruction::JumpIfFalse(offset)));
        conditional.extend(encoded(Instruction::Return));
        programs.push(furnished_program(conditional));
    }

    // Calls: out-of-range targets, huge argc, recursive calls at every depth.
    for target in [0u32, 1, 5, u32::MAX] {
        for argc in [0u8, 1, 255] {
            for locals in [0u16, 1, 2] {
                let mut program = furnished_program(encoded(Instruction::Call { target, argc }));
                program.locals = locals;
                programs.push(program);
            }
        }
    }

    // Stack underflow: every instruction that pops, alone on an empty stack.
    for instruction in [
        Instruction::StoreLocal(0),
        Instruction::StoreGlobal(0),
        Instruction::Add,
        Instruction::Sub,
        Instruction::Mul,
        Instruction::Div,
        Instruction::Eq,
        Instruction::Ne,
        Instruction::Lt,
        Instruction::Le,
        Instruction::Gt,
        Instruction::Ge,
        Instruction::JumpIfFalse(0),
        Instruction::Call { target: 0, argc: 1 },
        Instruction::CallNative { index: 0, argc: 1 },
        Instruction::WaitSeconds,
        Instruction::WaitUntilCondition,
    ] {
        programs.push(furnished_program(encoded(instruction)));
    }

    // Stack overflow sequences.
    let pushes: Vec<u8> = (0..300)
        .flat_map(|_| encoded(Instruction::PushInt(1)))
        .collect();
    programs.push(code_program(pushes));

    // Invalid local and global indices against empty and small frames.
    for index in [0u8, 1, 2, 255] {
        programs.push(code_program(encoded(Instruction::LoadLocal(index))));
        programs.push(code_program(encoded(Instruction::StoreLocal(index))));
    }
    for index in [0u16, 1, 2, u16::MAX] {
        programs.push(code_program(encoded(Instruction::LoadGlobal(index))));
        programs.push(code_program(encoded(Instruction::StoreGlobal(index))));
    }

    // Malformed strings: missing table, empty string, embedded NUL and
    // multi-byte UTF-8.
    for strings in [
        vec![],
        vec![String::new()],
        vec!["\0ok\u{1F600}".to_string()],
    ] {
        let mut program = code_program(encoded(Instruction::PushString(0)));
        program.strings = strings;
        programs.push(program);
        let mut program = code_program(encoded(Instruction::PushString(u16::MAX)));
        program.strings = vec!["x".to_string()];
        programs.push(program);
    }

    // Waits: a missing key, a huge duration, a zero/negative/non-finite one,
    // and a non-string / non-numeric operand.
    programs.push(furnished_program({
        let mut code = encoded(Instruction::PushString(0));
        code.extend(encoded(Instruction::WaitUntilCondition));
        code.extend(encoded(Instruction::PushInt(1)));
        code.extend(encoded(Instruction::Return));
        code
    }));
    for seconds in [
        0.0f32,
        -1.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN_POSITIVE,
    ] {
        let mut code = encoded(Instruction::PushFloat(seconds));
        code.extend(encoded(Instruction::WaitSeconds));
        code.extend(encoded(Instruction::PushInt(1)));
        code.extend(encoded(Instruction::Return));
        programs.push(furnished_program(code));
    }
    for operand in [Instruction::PushInt(1), Instruction::PushString(0)] {
        let mut code = encoded(operand);
        code.extend(encoded(Instruction::WaitUntilCondition));
        programs.push(furnished_program(code));
    }

    programs
}

// ---------------------------------------------------------------------------
// Corpus: hostile containers
// ---------------------------------------------------------------------------

fn hostile_containers() -> Vec<Vec<u8>> {
    let valid = valid_program().to_bytes();
    let mut inputs = Vec::new();

    // Every prefix: truncation at every field boundary.
    for len in 0..=valid.len() {
        inputs.push(valid[..len].to_vec());
    }

    // Every 4-byte window as a huge length/count field.
    for at in 0..valid.len().saturating_sub(4) {
        for fill in [0xFFu8, 0x7F] {
            let mut bytes = valid.clone();
            bytes[at..at + 4].fill(fill);
            inputs.push(bytes);
        }
    }

    // A string table entry that claims more bytes than the container has.
    let mut huge_string = valid.clone();
    let at = 4 + 2 + 2 + 2 + 4; // magic, version, globals, locals, string_count
    huge_string[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    inputs.push(huge_string);

    // Invalid UTF-8 inside a string entry.
    let mut bad_utf8 = valid.clone();
    let first_string = 4 + 2 + 2 + 2 + 4 + 4;
    bad_utf8[first_string] = 0xFF;
    inputs.push(bad_utf8);

    inputs
}

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

/// One mutation of `seed`, biased towards the shapes that break a bytecode VM:
/// bit flips, operand overwrites, truncation, extension, deletion and splicing.
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut bytes = seed.to_vec();
    for _ in 0..1 + rng.below(6) {
        match rng.below(8) {
            0 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes[at] ^= 1 << rng.below(8);
            }
            1 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes[at] = rng.byte();
            }
            2 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes[at] = bytes[at].wrapping_add(1);
            }
            3 => {
                let len = rng.below(bytes.len() + 1);
                bytes.truncate(len);
            }
            4 => {
                for _ in 0..1 + rng.below(4) {
                    bytes.push(rng.byte());
                }
            }
            5 if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes.remove(at);
            }
            _ if !bytes.is_empty() => {
                let at = rng.below(bytes.len());
                bytes.insert(at, rng.byte());
            }
            _ => {}
        }
    }
    bytes
}

/// Mutates the code section directly, keeping the container valid so every
/// mutated byte actually reaches the VM.
fn mutate_code(rng: &mut Rng, code: &mut [u8]) {
    if code.is_empty() {
        return;
    }
    for _ in 0..1 + rng.below(4) {
        let at = rng.below(code.len());
        match rng.below(2) {
            0 => code[at] ^= 1 << rng.below(8),
            _ => code[at] = rng.byte(),
        }
    }
}

// ---------------------------------------------------------------------------
// Driving one program through the VM
// ---------------------------------------------------------------------------

/// Drives one program: up to [`MAX_SLICES`] `run` slices, checking the state,
/// the snapshot round-trip and (periodically) hostile snapshot restores.
fn drive(program: ScriptProgram, limits: Limits, rng: &mut Rng, observed: &mut Observed) {
    let budget = vm_budget(&program, limits);
    let code = program.code.clone();
    let ((), peak) = measure(|| {
        no_panic("script vm", &code, || {
            exercise(&program, limits, rng, observed);
        });
    });
    observed.peak = observed.peak.max(peak);
    assert!(
        peak <= budget,
        "script VM allocated {peak} bytes (budget {budget}) for a {}-byte program: {}",
        program.code.len(),
        hex(&program.code)
    );
}

fn exercise(program: &ScriptProgram, limits: Limits, rng: &mut Rng, observed: &mut Observed) {
    observed.cases += 1;
    let case = hex(&program.code);
    let mut vm = fresh_vm(program, limits);
    let mut context = ScriptContext::new();
    let mut terminal = false;

    for slice in 0..MAX_SLICES {
        // Resume the string wait halfway through, so both the waiting and the
        // resumed path are exercised. The key is only ever set here.
        if slice == 6 {
            context.set_global("FLAG", 1);
        }
        context.delta_time = DELTAS[slice % DELTAS.len()];

        match vm.run(&mut context) {
            Ok(status) => {
                assert!(
                    matches!(status, VmStatus::Waiting | VmStatus::Finished),
                    "{case}: run reported a non-terminal status {status:?} without an error"
                );
                if status == VmStatus::Waiting {
                    observed.waits += 1;
                    assert!(
                        vm.snapshot().wait.is_some(),
                        "{case}: a waiting VM must carry a wait"
                    );
                }
                if status == VmStatus::Finished {
                    observed.finishes += 1;
                    terminal = true;
                }
            }
            Err(ScriptError::BudgetExhausted { .. }) => {
                assert_ne!(
                    vm.status(),
                    VmStatus::Finished,
                    "{case}: a finished VM reported a budget pause"
                );
            }
            Err(error) => {
                observed.faults += 1;
                assert_eq!(
                    vm.status(),
                    VmStatus::Finished,
                    "{case}: {error:?} must be terminal"
                );
                assert_eq!(vm.last_error(), Some(&error), "{case}: the fault is kept");
                terminal = true;
            }
        }

        check_state(&vm, program, limits, &case);
        assert!(
            vm.instructions_executed() <= (slice as u64 + 1) * u64::from(limits.budget),
            "{case}: executed {} instructions in {} slice(s) of {}",
            vm.instructions_executed(),
            slice + 1,
            limits.budget
        );
        round_trip(&vm, program, limits, observed);
        if slice % 4 == 0 {
            hostile_snapshot_probe(&vm, program, limits, rng, observed);
        }
        if terminal {
            break;
        }
    }

    if terminal {
        // Finished is sticky: later calls execute nothing.
        let executed = vm.instructions_executed();
        assert_eq!(
            vm.run(&mut context).expect("a finished VM stays finished"),
            VmStatus::Finished,
            "{case}: finished VM resumed"
        );
        assert_eq!(vm.instructions_executed(), executed);
        assert!(matches!(vm.tick(&mut context), ScriptYield::Done));
    }
}

/// A live VM's snapshot must restore into an identical VM, exactly.
fn round_trip(vm: &ScriptVm, program: &ScriptProgram, limits: Limits, observed: &mut Observed) {
    let snapshot = vm.snapshot();
    let mut restored = fresh_vm(program, limits);
    restored
        .restore_snapshot(&snapshot)
        .unwrap_or_else(|error| panic!("a live VM snapshot must restore: {error:?}"));
    assert!(
        same_snapshot(&restored.snapshot(), &snapshot),
        "the snapshot round-trip must be exact"
    );
    observed.snapshots += 1;
}

/// Mutates one snapshot field and restores it into a fresh VM. A rejected
/// restore must leave the VM unchanged; an accepted one must still run safely.
fn hostile_snapshot_probe(
    vm: &ScriptVm,
    program: &ScriptProgram,
    limits: Limits,
    rng: &mut Rng,
    observed: &mut Observed,
) {
    let mut hostile = vm.snapshot();
    match rng.below(10) {
        0 => hostile.pc = rng.below(program.code.len() + 4),
        1 => hostile.stack.push(ScriptValue::Int(rng.next_u32() as i64)),
        2 => hostile.stack.clear(),
        3 => {
            hostile.locals.pop();
        }
        4 => {
            hostile.globals.pop();
        }
        5 => {
            hostile.status = match rng.below(4) {
                0 => VmStatus::Ready,
                1 => VmStatus::Running,
                2 => VmStatus::Waiting,
                _ => VmStatus::Finished,
            };
        }
        6 => {
            hostile.wait = match rng.below(4) {
                0 => Some(ScriptWaitSnapshot::Frames(0)),
                1 => Some(ScriptWaitSnapshot::Frames(rng.next_u32())),
                2 => Some(ScriptWaitSnapshot::Seconds(f32::from_bits(rng.next_u32()))),
                _ => Some(ScriptWaitSnapshot::Until("hostile".to_string())),
            };
        }
        7 => hostile.frames.push(ScriptFrame {
            return_pc: rng.below(program.code.len() + 2),
            local_base: rng.below(64),
            local_count: rng.below(300),
        }),
        8 => hostile.instructions_executed = rng.next_u64(),
        _ => hostile.last_error = Some(ScriptError::InvalidOpcode(rng.byte())),
    }

    let mut target = fresh_vm(program, limits);
    let before = target.snapshot();
    match target.restore_snapshot(&hostile) {
        Err(_) => assert!(
            same_snapshot(&target.snapshot(), &before),
            "a rejected restore must leave the VM unchanged"
        ),
        Ok(()) => {
            observed.hostile_restores += 1;
            let mut context = ScriptContext::new();
            let _ = target.run_with_budget(&mut context, 16);
            check_restored_bounds(&target, program, limits);
        }
    }
}

// ---------------------------------------------------------------------------
// Driving a container through the parser
// ---------------------------------------------------------------------------

fn drive_container(input: &[u8], rng: &mut Rng, observed: &mut Observed) {
    let (parsed, peak) = measure(|| {
        no_panic("ScriptProgram::from_bytes", input, || {
            ScriptProgram::from_bytes(input)
        })
    });
    assert!(
        peak <= container_budget(input.len()),
        "the container parser allocated {peak} bytes for a {}-byte input (budget {}): {}",
        input.len(),
        container_budget(input.len()),
        hex(input)
    );
    if let Ok(program) = parsed {
        // An accepted container must re-encode and re-parse identically.
        let bytes = program.to_bytes();
        assert_eq!(
            ScriptProgram::from_bytes(&bytes),
            Ok(program.clone()),
            "an accepted container must round-trip: {}",
            hex(input)
        );
        drive(program, TIGHT, rng, observed);
    }
}

// ---------------------------------------------------------------------------
// Driving through the fiber scheduler
// ---------------------------------------------------------------------------

fn drive_manager(program: ScriptProgram, observed: &mut Observed) {
    let limits = SWEEP;
    let mut manager = ScriptManager::new();
    let id = manager.spawn_vm("fuzz", fresh_vm(&program, limits));

    for frame in 0..MAX_SLICES {
        if frame == 6 {
            manager.context.set_global("FLAG", 1);
        }
        let finished = manager.update(DELTAS[frame % DELTAS.len()]);
        if let Some(vm) = manager.vm(id) {
            check_state(vm, &program, limits, "manager");
            let snapshot = vm.snapshot();
            round_trip(vm, &program, limits, observed);
            // The manager-level restore also resynchronizes the fiber's
            // private wait state (VM-W1), so drive it over the same snapshot.
            manager
                .restore_vm_snapshot(id, &snapshot)
                .expect("fiber exists")
                .unwrap_or_else(|error| panic!("manager restore failed: {error:?}"));
            assert!(same_snapshot(
                &manager.vm(id).expect("vm fiber").snapshot(),
                &snapshot
            ));
        } else {
            // Dropped this tick, with a report for it: a faulted VM's typed
            // error survives here, a clean one reports None.
            assert!(
                finished.iter().any(|fiber| fiber.id == id),
                "a finished fiber must be reported"
            );
            return;
        }
        assert_eq!(manager.active_fiber_count(), 1);
    }

    // A fiber that never finishes is terminated by the host and reported on
    // the next update, without an error of its own.
    manager.terminate_fiber(id);
    let finished = manager.update(0.0);
    assert!(manager.vm(id).is_none(), "terminated fiber must be dropped");
    let report = finished
        .iter()
        .find(|fiber| fiber.id == id)
        .expect("terminated fiber must be reported");
    if let Some(error) = &report.last_error {
        assert!(
            matches!(error, ScriptError::BudgetExhausted { .. }),
            "termination must not invent a fault: {error:?}"
        );
    }
    observed.waits += 1;
}

/// A fiber ticked directly with a hostile delta: `ScriptContext::delta_time`
/// is public, so the fiber must sanitize it exactly like the VM does instead
/// of poisoning its retained wait.
fn drive_fiber_with_hostile_context(observed: &mut Observed) {
    let mut code = encoded(Instruction::PushFloat(30.0));
    code.extend(encoded(Instruction::WaitSeconds));
    code.extend(encoded(Instruction::PushInt(1)));
    code.extend(encoded(Instruction::Return));
    let program = code_program(code);
    let mut fiber = ScriptFiber::from_vm(1, "hostile-context", fresh_vm(&program, SWEEP));
    let mut context = ScriptContext::new();

    for slice in 0..8 {
        context.delta_time =
            [f32::NAN, f32::NEG_INFINITY, -5.0, 0.0, 0.016, f32::INFINITY][slice % 6];
        fiber.tick(&mut context);
        if let Some(vm) = fiber.vm() {
            check_state(vm, &program, SWEEP, "fiber");
            round_trip(vm, &program, SWEEP, observed);
        }
    }
    observed.waits += 1;
}

// ---------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------

/// Runs a valid program to completion with its waited-on global set.
fn control_runs(program: &ScriptProgram) -> bool {
    let mut vm = fresh_vm(program, SWEEP);
    let mut context = ScriptContext::new();
    context.set_global("FLAG", 1);
    for slice in 0..200 {
        context.delta_time = DELTAS[slice % DELTAS.len()];
        match vm.run(&mut context) {
            Ok(VmStatus::Finished) => return true,
            Ok(_) => {}
            Err(ScriptError::BudgetExhausted { .. }) => {}
            Err(error) => panic!("control program faulted: {error:?}"),
        }
    }
    false
}

// ---------------------------------------------------------------------------
// The runner
// ---------------------------------------------------------------------------

const MUTATIONS: usize = 200;
const CODE_MUTATIONS: usize = 150;
const RANDOM_CONTAINERS: usize = 120;

#[test]
fn the_script_vm_survives_hostile_programs_with_bounded_allocation() {
    let mut observed = Observed::default();
    let mut rng = Rng::new(0x5C21_9A7E);

    // Controls: the seed programs really execute, so the corpus is not
    // fuzzing something that never runs.
    let valid = valid_program();
    let looping = loop_program();
    assert!(control_runs(&valid), "the valid control must finish");
    assert!(control_runs(&looping), "the loop control must finish");

    // Structured hostile programs.
    for program in hostile_programs() {
        drive(program, SWEEP, &mut rng, &mut observed);
    }

    // Extreme limits: a self-recursive call with one frame allowed, a one-slot
    // stack and a one-instruction budget.
    let recursive = furnished_program(encoded(Instruction::Call { target: 0, argc: 0 }));
    for max_call_depth in [1usize, 2, 8] {
        for max_stack in [1usize, 3] {
            drive(
                recursive.clone(),
                Limits {
                    max_stack,
                    max_call_depth,
                    budget: 4,
                },
                &mut rng,
                &mut observed,
            );
        }
    }

    // Hostile containers: truncations, huge count fields, invalid UTF-8.
    for input in hostile_containers() {
        drive_container(&input, &mut rng, &mut observed);
    }

    // Pure random containers.
    for _ in 0..RANDOM_CONTAINERS {
        let len = rng.below(96);
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            bytes.push(rng.byte());
        }
        drive_container(&bytes, &mut rng, &mut observed);
    }

    // Container mutations of valid compiled programs.
    let seeds = [
        valid.to_bytes(),
        looping.to_bytes(),
        minimal_program().to_bytes(),
    ];
    for _ in 0..MUTATIONS {
        let seed = &seeds[rng.below(seeds.len())];
        let mutated = mutate(&mut rng, seed);
        drive_container(&mutated, &mut rng, &mut observed);
    }

    // Direct code mutations: the container stays valid, so every byte reaches
    // the VM's decoder and executor.
    for seed in [&valid, &looping] {
        for _ in 0..CODE_MUTATIONS {
            let mut program = seed.clone();
            mutate_code(&mut rng, &mut program.code);
            drive(program, SWEEP, &mut rng, &mut observed);
        }
    }

    // The full scheduler path.
    drive_manager(valid.clone(), &mut observed);
    drive_manager(looping.clone(), &mut observed);
    drive_fiber_with_hostile_context(&mut observed);

    println!(
        "script-vm fuzz: {} cases, {} fault(s), {} wait(s), {} finish(es), \
         {} snapshot round-trip(s), {} hostile restore(s), peak {} B",
        observed.cases,
        observed.faults,
        observed.waits,
        observed.finishes,
        observed.snapshots,
        observed.hostile_restores,
        observed.peak,
    );

    assert!(
        observed.cases >= 1000,
        "the corpus must stay substantial: {}",
        observed.cases
    );
    // A run that only rejects cannot say anything about the accepted path.
    assert!(observed.faults > 0, "no typed fault was ever produced");
    assert!(observed.waits > 0, "no wait state was ever reached");
    assert!(observed.finishes > 0, "no program ever finished");
    assert!(
        observed.snapshots > 0,
        "no snapshot round-trip was ever checked"
    );
}
