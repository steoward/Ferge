use std::collections::HashMap;
use std::sync::Arc;

/// Yield status returned by a script step indicating how it wants to be resumed.
pub enum ScriptYield {
    /// Resumes on the next frame immediately.
    Yield,
    /// Suspends execution for the specified number of simulation frames.
    WaitFrames(u32),
    /// Suspends execution for the given duration in seconds.
    WaitSeconds(f32),
    /// Suspends execution until the provided condition closure evaluates to true.
    WaitUntil(Box<dyn Fn(&ScriptContext) -> bool + Send + Sync>),
    /// Signals that the script has completed and should be terminated.
    Done,
}

/// Shared execution context passed to script steps (RAGE script globals & engine events).
#[derive(Default)]
pub struct ScriptContext {
    pub delta_time: f32,
    pub total_time: f32,
    pub frame_count: u64,
    /// Script globals / state flags accessible across all running fibers.
    pub globals: HashMap<String, i64>,
    pub string_globals: HashMap<String, String>,
    /// Custom event triggers dispatched by scripts.
    pub triggered_events: Vec<String>,
}

impl ScriptContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_global(&mut self, key: impl Into<String>, value: i64) {
        self.globals.insert(key.into(), value);
    }

    pub fn get_global(&self, key: &str) -> i64 {
        self.globals.get(key).copied().unwrap_or(0)
    }

    pub fn set_string(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.string_globals.insert(key.into(), value.into());
    }

    pub fn get_string(&self, key: &str) -> Option<&str> {
        self.string_globals.get(key).map(|s| s.as_str())
    }

    pub fn emit_event(&mut self, event: impl Into<String>) {
        self.triggered_events.push(event.into());
    }
}

enum FiberWaitCondition {
    None,
    Frames(u32),
    Seconds(f32),
    Predicate(Box<dyn Fn(&ScriptContext) -> bool + Send + Sync>),
}

/// Body of a script fiber: either a Rust closure or a bytecode VM thread.
enum FiberBody {
    Closure(Box<dyn FnMut(&mut ScriptContext) -> ScriptYield + Send + Sync>),
    Vm(Box<ScriptVm>),
}

/// A lightweight cooperatively scheduled script fiber (RAGE .ysc thread equivalent).
pub struct ScriptFiber {
    pub id: u32,
    pub name: String,
    pub is_finished: bool,
    wait_condition: FiberWaitCondition,
    body: FiberBody,
}

impl ScriptFiber {
    pub fn new<F>(id: u32, name: impl Into<String>, step_fn: F) -> Self
    where
        F: FnMut(&mut ScriptContext) -> ScriptYield + Send + Sync + 'static,
    {
        Self {
            id,
            name: name.into(),
            is_finished: false,
            wait_condition: FiberWaitCondition::None,
            body: FiberBody::Closure(Box::new(step_fn)),
        }
    }

    /// Creates a fiber that drives a bytecode VM thread.
    pub fn from_vm(id: u32, name: impl Into<String>, vm: ScriptVm) -> Self {
        Self {
            id,
            name: name.into(),
            is_finished: false,
            wait_condition: FiberWaitCondition::None,
            body: FiberBody::Vm(Box::new(vm)),
        }
    }

    /// Returns the bytecode VM backing this fiber, if any.
    pub fn vm(&self) -> Option<&ScriptVm> {
        match &self.body {
            FiberBody::Vm(vm) => Some(vm),
            FiberBody::Closure(_) => None,
        }
    }

    /// Returns the bytecode VM backing this fiber mutably, if any.
    pub fn vm_mut(&mut self) -> Option<&mut ScriptVm> {
        match &mut self.body {
            FiberBody::Vm(vm) => Some(vm),
            FiberBody::Closure(_) => None,
        }
    }

    /// Evaluates waiting conditions and executes one step if ready.
    pub fn tick(&mut self, ctx: &mut ScriptContext) {
        if self.is_finished {
            return;
        }

        let ready = match &mut self.wait_condition {
            FiberWaitCondition::None => true,
            FiberWaitCondition::Frames(frames) => {
                if *frames <= 1 {
                    true
                } else {
                    *frames -= 1;
                    false
                }
            }
            FiberWaitCondition::Seconds(secs) => {
                *secs -= ctx.delta_time;
                *secs <= 0.0
            }
            FiberWaitCondition::Predicate(pred) => pred(ctx),
        };

        if ready {
            self.wait_condition = FiberWaitCondition::None;
            let outcome = match &mut self.body {
                FiberBody::Closure(step_fn) => step_fn(ctx),
                FiberBody::Vm(vm) => vm.tick(ctx),
            };
            match outcome {
                ScriptYield::Yield => {
                    self.wait_condition = FiberWaitCondition::None;
                }
                ScriptYield::WaitFrames(f) => {
                    self.wait_condition = FiberWaitCondition::Frames(f);
                }
                ScriptYield::WaitSeconds(s) => {
                    self.wait_condition = FiberWaitCondition::Seconds(s);
                }
                ScriptYield::WaitUntil(pred) => {
                    self.wait_condition = FiberWaitCondition::Predicate(pred);
                }
                ScriptYield::Done => {
                    self.is_finished = true;
                }
            }
        }
    }
}

/// Cooperative script manager running gameplay mission threads and ambient cutscenes.
pub struct ScriptManager {
    pub context: ScriptContext,
    fibers: Vec<ScriptFiber>,
    next_fiber_id: u32,
}

impl Default for ScriptManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptManager {
    pub fn new() -> Self {
        Self {
            context: ScriptContext::new(),
            fibers: Vec::new(),
            next_fiber_id: 1,
        }
    }

    /// Spawns a new cooperative script fiber into the scheduler.
    pub fn spawn_fiber<F>(&mut self, name: impl Into<String>, step_fn: F) -> u32
    where
        F: FnMut(&mut ScriptContext) -> ScriptYield + Send + Sync + 'static,
    {
        let id = self.next_fiber_id;
        self.next_fiber_id += 1;
        self.fibers.push(ScriptFiber::new(id, name, step_fn));
        id
    }

    /// Ticks all active fibers and advances context time.
    pub fn update(&mut self, dt: f32) {
        self.context.delta_time = dt;
        self.context.total_time += dt;
        self.context.frame_count += 1;
        self.context.triggered_events.clear();

        for fiber in &mut self.fibers {
            fiber.tick(&mut self.context);
        }

        // Clean up completed fibers
        self.fibers.retain(|f| !f.is_finished);
    }

    pub fn active_fiber_count(&self) -> usize {
        self.fibers.len()
    }

    pub fn terminate_fiber(&mut self, id: u32) {
        if let Some(fiber) = self.fibers.iter_mut().find(|f| f.id == id) {
            fiber.is_finished = true;
        }
    }

    /// Spawns a bytecode VM as a cooperative script fiber.
    pub fn spawn_vm(&mut self, name: impl Into<String>, vm: ScriptVm) -> u32 {
        let id = self.next_fiber_id;
        self.next_fiber_id += 1;
        self.fibers.push(ScriptFiber::from_vm(id, name, vm));
        id
    }

    /// Returns the VM backing a fiber, if it is a bytecode fiber.
    pub fn vm(&self, id: u32) -> Option<&ScriptVm> {
        self.fibers
            .iter()
            .find(|f| f.id == id)
            .and_then(ScriptFiber::vm)
    }

    /// Returns the VM backing a fiber mutably, if it is a bytecode fiber.
    pub fn vm_mut(&mut self, id: u32) -> Option<&mut ScriptVm> {
        self.fibers
            .iter_mut()
            .find(|f| f.id == id)
            .and_then(ScriptFiber::vm_mut)
    }
}

// ============================================================================
// YSC-like script bytecode VM
// ============================================================================
//
// The container is a magic/version header followed by a code section, a static
// string table and a native function table (names + declared arity). The
// instruction set is a small documented subset; see `Instruction`.
//
// Serialized layout (all integers little-endian):
//
//   magic: [u8; 4] = "OWSC"
//   version: u16
//   global_count: u16
//   local_count: u16
//   string_count: u32, then per string: len: u32, utf8 bytes
//   native_count: u32, then per native: name_len: u32, name bytes, arity: u8
//   code_len: u32, then code bytes

/// Magic bytes at the start of a serialized script program container.
pub const SCRIPT_MAGIC: [u8; 4] = *b"OWSC";
/// Container format version understood by [`ScriptProgram::from_bytes`].
pub const SCRIPT_VERSION: u16 = 1;
/// Default operand stack limit for a [`ScriptVm`].
pub const DEFAULT_STACK_LIMIT: usize = 256;
/// Default number of instructions a [`ScriptVm`] may execute per tick.
pub const DEFAULT_INSTRUCTION_BUDGET: u32 = 1024;

/// A dynamically typed value manipulated by script bytecode.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptValue {
    Int(i64),
    Float(f32),
    Str(String),
}

impl ScriptValue {
    /// Returns the value as an integer, truncating floats toward zero.
    pub fn as_int(&self) -> Option<i64> {
        match self {
            ScriptValue::Int(value) => Some(*value),
            ScriptValue::Float(value) => Some(*value as i64),
            ScriptValue::Str(_) => None,
        }
    }

    /// Returns the value as a float, widening integers.
    pub fn as_float(&self) -> Option<f32> {
        match self {
            ScriptValue::Int(value) => Some(*value as f32),
            ScriptValue::Float(value) => Some(*value),
            ScriptValue::Str(_) => None,
        }
    }

    /// Returns the value as a string slice when it is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            ScriptValue::Str(value) => Some(value),
            _ => None,
        }
    }

    /// Script truthiness: zero numbers and empty strings are false.
    pub fn is_truthy(&self) -> bool {
        match self {
            ScriptValue::Int(value) => *value != 0,
            ScriptValue::Float(value) => *value != 0.0,
            ScriptValue::Str(value) => !value.is_empty(),
        }
    }
}

impl From<i64> for ScriptValue {
    fn from(value: i64) -> Self {
        ScriptValue::Int(value)
    }
}

impl From<f32> for ScriptValue {
    fn from(value: f32) -> Self {
        ScriptValue::Float(value)
    }
}

impl<'a> From<&'a str> for ScriptValue {
    fn from(value: &'a str) -> Self {
        ScriptValue::Str(value.to_string())
    }
}

impl From<String> for ScriptValue {
    fn from(value: String) -> Self {
        ScriptValue::Str(value)
    }
}

impl std::fmt::Display for ScriptValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScriptValue::Int(value) => write!(f, "{value}"),
            ScriptValue::Float(value) => write!(f, "{value}"),
            ScriptValue::Str(value) => write!(f, "{value}"),
        }
    }
}

/// Typed failure raised while decoding or executing script bytecode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptError {
    /// The decoder encountered an opcode outside the documented subset.
    InvalidOpcode(u8),
    /// The program counter ran past the end of the code section.
    EndOfCode { pc: usize },
    /// An instruction operand was cut off by the end of the code section.
    TruncatedInstruction { pc: usize, opcode: u8 },
    /// A jump target fell outside the code section.
    InvalidJump(i32),
    /// An instruction needed more stack operands than were available.
    StackUnderflow {
        opcode: &'static str,
        needed: usize,
        available: usize,
    },
    /// Pushing an operand would exceed the configured stack limit.
    StackOverflow { limit: usize },
    /// An operand had the wrong type for the instruction.
    TypeMismatch {
        opcode: &'static str,
        expected: &'static str,
    },
    /// Integer or float division by zero.
    DivisionByZero,
    /// A string-table index was outside the program's string table.
    BadStringIndex(usize),
    /// A local slot index was outside the program's local frame.
    BadLocalIndex(usize),
    /// A global slot index was outside the program's global frame.
    BadGlobalIndex(usize),
    /// A native-table index was outside the program's native table.
    BadNativeIndex(usize),
    /// The program called a native that the registry does not provide.
    UnknownNative { index: u16, name: String },
    /// A native was called with a different argument count than declared.
    ArityMismatch {
        native: String,
        expected: u8,
        got: u8,
    },
    /// A native callback rejected the call.
    NativeError(String),
    /// The per-tick instruction budget was exhausted (infinite-loop guard).
    BudgetExhausted { limit: u32 },
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScriptError::InvalidOpcode(opcode) => write!(f, "invalid opcode 0x{opcode:02X}"),
            ScriptError::EndOfCode { pc } => {
                write!(f, "program counter {pc} ran past the code section")
            }
            ScriptError::TruncatedInstruction { pc, opcode } => {
                write!(f, "truncated instruction 0x{opcode:02X} at pc {pc}")
            }
            ScriptError::InvalidJump(offset) => write!(f, "invalid jump offset {offset}"),
            ScriptError::StackUnderflow {
                opcode,
                needed,
                available,
            } => {
                write!(
                    f,
                    "{opcode} needs {needed} stack operand(s), {available} available"
                )
            }
            ScriptError::StackOverflow { limit } => {
                write!(f, "operand stack exceeded {limit} entries")
            }
            ScriptError::TypeMismatch { opcode, expected } => {
                write!(f, "{opcode} expected {expected}")
            }
            ScriptError::DivisionByZero => write!(f, "division by zero"),
            ScriptError::BadStringIndex(index) => write!(f, "string index {index} out of range"),
            ScriptError::BadLocalIndex(index) => write!(f, "local slot {index} out of range"),
            ScriptError::BadGlobalIndex(index) => write!(f, "global slot {index} out of range"),
            ScriptError::BadNativeIndex(index) => write!(f, "native index {index} out of range"),
            ScriptError::UnknownNative { index, name } => {
                write!(f, "native {name} (index {index}) is not registered")
            }
            ScriptError::ArityMismatch {
                native,
                expected,
                got,
            } => {
                write!(
                    f,
                    "native {native} expects {expected} argument(s), got {got}"
                )
            }
            ScriptError::NativeError(message) => write!(f, "native error: {message}"),
            ScriptError::BudgetExhausted { limit } => {
                write!(f, "instruction budget of {limit} exhausted")
            }
        }
    }
}

impl std::error::Error for ScriptError {}

/// Typed failure raised while parsing a serialized script program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptFormatError {
    /// The container did not start with [`SCRIPT_MAGIC`].
    BadMagic([u8; 4]),
    /// The container version is not supported by this build.
    UnsupportedVersion(u16),
    /// The container ended in the middle of a field.
    Truncated,
    /// A string table or native table entry was not valid UTF-8.
    InvalidUtf8,
}

impl std::fmt::Display for ScriptFormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScriptFormatError::BadMagic(found) => write!(f, "bad script magic: {found:?}"),
            ScriptFormatError::UnsupportedVersion(version) => {
                write!(f, "unsupported script container version {version}")
            }
            ScriptFormatError::Truncated => write!(f, "truncated script container"),
            ScriptFormatError::InvalidUtf8 => write!(f, "script table contains invalid UTF-8"),
        }
    }
}

impl std::error::Error for ScriptFormatError {}

/// One entry of a program's native function table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDef {
    pub name: String,
    pub arity: u8,
}

/// A loaded script bytecode container.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScriptProgram {
    pub globals: u16,
    pub locals: u16,
    pub code: Vec<u8>,
    pub strings: Vec<String>,
    pub natives: Vec<NativeDef>,
}

impl ScriptProgram {
    /// Serializes the program back into the documented container format.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&SCRIPT_MAGIC);
        out.extend_from_slice(&SCRIPT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.globals.to_le_bytes());
        out.extend_from_slice(&self.locals.to_le_bytes());

        out.extend_from_slice(&(self.strings.len() as u32).to_le_bytes());
        for string in &self.strings {
            out.extend_from_slice(&(string.len() as u32).to_le_bytes());
            out.extend_from_slice(string.as_bytes());
        }

        out.extend_from_slice(&(self.natives.len() as u32).to_le_bytes());
        for native in &self.natives {
            out.extend_from_slice(&(native.name.len() as u32).to_le_bytes());
            out.extend_from_slice(native.name.as_bytes());
            out.push(native.arity);
        }

        out.extend_from_slice(&(self.code.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.code);
        out
    }

    /// Parses a container produced by [`ScriptProgram::to_bytes`].
    pub fn from_bytes(data: &[u8]) -> Result<Self, ScriptFormatError> {
        let mut cursor = 0;
        let magic = read_array::<4>(data, &mut cursor)?;
        if magic != SCRIPT_MAGIC {
            return Err(ScriptFormatError::BadMagic(magic));
        }
        let version = u16::from_le_bytes(read_array::<2>(data, &mut cursor)?);
        if version != SCRIPT_VERSION {
            return Err(ScriptFormatError::UnsupportedVersion(version));
        }

        let globals = u16::from_le_bytes(read_array::<2>(data, &mut cursor)?);
        let locals = u16::from_le_bytes(read_array::<2>(data, &mut cursor)?);

        let string_count = u32::from_le_bytes(read_array::<4>(data, &mut cursor)?);
        let mut strings = Vec::new();
        for _ in 0..string_count {
            let len = u32::from_le_bytes(read_array::<4>(data, &mut cursor)?) as usize;
            let bytes = read_slice(data, &mut cursor, len)?;
            let string = std::str::from_utf8(bytes).map_err(|_| ScriptFormatError::InvalidUtf8)?;
            strings.push(string.to_string());
        }

        let native_count = u32::from_le_bytes(read_array::<4>(data, &mut cursor)?);
        let mut natives = Vec::new();
        for _ in 0..native_count {
            let len = u32::from_le_bytes(read_array::<4>(data, &mut cursor)?) as usize;
            let bytes = read_slice(data, &mut cursor, len)?;
            let name = std::str::from_utf8(bytes).map_err(|_| ScriptFormatError::InvalidUtf8)?;
            let arity = read_array::<1>(data, &mut cursor)?[0];
            natives.push(NativeDef {
                name: name.to_string(),
                arity,
            });
        }

        let code_len = u32::from_le_bytes(read_array::<4>(data, &mut cursor)?) as usize;
        let code = read_slice(data, &mut cursor, code_len)?.to_vec();

        Ok(ScriptProgram {
            globals,
            locals,
            code,
            strings,
            natives,
        })
    }
}

fn read_slice<'a>(
    data: &'a [u8],
    cursor: &mut usize,
    len: usize,
) -> Result<&'a [u8], ScriptFormatError> {
    let end = cursor
        .checked_add(len)
        .ok_or(ScriptFormatError::Truncated)?;
    let slice = data.get(*cursor..end).ok_or(ScriptFormatError::Truncated)?;
    *cursor = end;
    Ok(slice)
}

fn read_array<const N: usize>(
    data: &[u8],
    cursor: &mut usize,
) -> Result<[u8; N], ScriptFormatError> {
    let slice = read_slice(data, cursor, N)?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    Ok(out)
}

/// Opcode bytes of the documented instruction subset.
mod opcodes {
    pub const PUSH_INT: u8 = 0x01;
    pub const PUSH_FLOAT: u8 = 0x02;
    pub const PUSH_STRING: u8 = 0x03;

    pub const LOAD_LOCAL: u8 = 0x10;
    pub const STORE_LOCAL: u8 = 0x11;
    pub const LOAD_GLOBAL: u8 = 0x12;
    pub const STORE_GLOBAL: u8 = 0x13;

    pub const ADD: u8 = 0x20;
    pub const SUB: u8 = 0x21;
    pub const MUL: u8 = 0x22;
    pub const DIV: u8 = 0x23;

    pub const EQ: u8 = 0x30;
    pub const NE: u8 = 0x31;
    pub const LT: u8 = 0x32;
    pub const LE: u8 = 0x33;
    pub const GT: u8 = 0x34;
    pub const GE: u8 = 0x35;

    pub const JUMP: u8 = 0x40;
    pub const JUMP_IF_FALSE: u8 = 0x41;

    pub const CALL_NATIVE: u8 = 0x50;

    pub const RETURN: u8 = 0x60;
    pub const WAIT: u8 = 0x61;
}

/// One decoded instruction from the documented bytecode subset.
///
/// The encoding is little-endian and every operand is fixed width: an opcode
/// `u8` followed by its operands.
#[derive(Debug, Clone, PartialEq)]
pub enum Instruction {
    /// `0x01`: push an 8-byte signed integer.
    PushInt(i64),
    /// `0x02`: push a 4-byte IEEE-754 float.
    PushFloat(f32),
    /// `0x03`: push the string at index `u16` of the static string table.
    PushString(u16),
    /// `0x10`: push the value of local slot `u8`.
    LoadLocal(u8),
    /// `0x11`: pop into local slot `u8`.
    StoreLocal(u8),
    /// `0x12`: push the value of global slot `u16`.
    LoadGlobal(u16),
    /// `0x13`: pop into global slot `u16`.
    StoreGlobal(u16),
    /// `0x20`: pop two numbers, push their sum.
    Add,
    /// `0x21`: pop two numbers, push their difference.
    Sub,
    /// `0x22`: pop two numbers, push their product.
    Mul,
    /// `0x23`: pop two numbers, push their quotient.
    Div,
    /// `0x30`: pop two comparable values, push `1` when equal else `0`.
    Eq,
    /// `0x31`: pop two comparable values, push `1` when unequal else `0`.
    Ne,
    /// `0x32`: pop two comparable values, push `1` when left < right else `0`.
    Lt,
    /// `0x33`: pop two comparable values, push `1` when left <= right else `0`.
    Le,
    /// `0x34`: pop two comparable values, push `1` when left > right else `0`.
    Gt,
    /// `0x35`: pop two comparable values, push `1` when left >= right else `0`.
    Ge,
    /// `0x40`: jump by a signed offset relative to the next instruction.
    Jump(i32),
    /// `0x41`: pop a value and jump when it is falsy.
    JumpIfFalse(i32),
    /// `0x50`: call native table entry `index` with `argc` arguments.
    CallNative { index: u16, argc: u8 },
    /// `0x60`: finish the thread.
    Return,
    /// `0x61`: yield the fiber for one frame.
    Wait,
}

impl Instruction {
    /// Appends the encoded instruction to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Instruction::PushInt(value) => {
                out.push(opcodes::PUSH_INT);
                out.extend_from_slice(&value.to_le_bytes());
            }
            Instruction::PushFloat(value) => {
                out.push(opcodes::PUSH_FLOAT);
                out.extend_from_slice(&value.to_le_bytes());
            }
            Instruction::PushString(index) => {
                out.push(opcodes::PUSH_STRING);
                out.extend_from_slice(&index.to_le_bytes());
            }
            Instruction::LoadLocal(index) => {
                out.push(opcodes::LOAD_LOCAL);
                out.push(*index);
            }
            Instruction::StoreLocal(index) => {
                out.push(opcodes::STORE_LOCAL);
                out.push(*index);
            }
            Instruction::LoadGlobal(index) => {
                out.push(opcodes::LOAD_GLOBAL);
                out.extend_from_slice(&index.to_le_bytes());
            }
            Instruction::StoreGlobal(index) => {
                out.push(opcodes::STORE_GLOBAL);
                out.extend_from_slice(&index.to_le_bytes());
            }
            Instruction::Add => out.push(opcodes::ADD),
            Instruction::Sub => out.push(opcodes::SUB),
            Instruction::Mul => out.push(opcodes::MUL),
            Instruction::Div => out.push(opcodes::DIV),
            Instruction::Eq => out.push(opcodes::EQ),
            Instruction::Ne => out.push(opcodes::NE),
            Instruction::Lt => out.push(opcodes::LT),
            Instruction::Le => out.push(opcodes::LE),
            Instruction::Gt => out.push(opcodes::GT),
            Instruction::Ge => out.push(opcodes::GE),
            Instruction::Jump(offset) => {
                out.push(opcodes::JUMP);
                out.extend_from_slice(&offset.to_le_bytes());
            }
            Instruction::JumpIfFalse(offset) => {
                out.push(opcodes::JUMP_IF_FALSE);
                out.extend_from_slice(&offset.to_le_bytes());
            }
            Instruction::CallNative { index, argc } => {
                out.push(opcodes::CALL_NATIVE);
                out.extend_from_slice(&index.to_le_bytes());
                out.push(*argc);
            }
            Instruction::Return => out.push(opcodes::RETURN),
            Instruction::Wait => out.push(opcodes::WAIT),
        }
    }

    /// Number of bytes this instruction occupies in the code section.
    pub fn encoded_len(&self) -> usize {
        match self {
            Instruction::PushInt(_) | Instruction::PushFloat(_) => 9,
            Instruction::PushString(_)
            | Instruction::LoadGlobal(_)
            | Instruction::StoreGlobal(_) => 3,
            Instruction::LoadLocal(_) | Instruction::StoreLocal(_) => 2,
            Instruction::Jump(_) | Instruction::JumpIfFalse(_) => 5,
            Instruction::CallNative { .. } => 4,
            _ => 1,
        }
    }

    /// Decodes one instruction at `pc`, returning it and the next program counter.
    pub fn decode(code: &[u8], pc: usize) -> Result<(Self, usize), ScriptError> {
        let opcode = *code.get(pc).ok_or(ScriptError::EndOfCode { pc })?;
        let mut cursor = pc + 1;
        let instruction =
            match opcode {
                opcodes::PUSH_INT => Instruction::PushInt(i64::from_le_bytes(read_operand::<8>(
                    code,
                    &mut cursor,
                    pc,
                    opcode,
                )?)),
                opcodes::PUSH_FLOAT => Instruction::PushFloat(f32::from_le_bytes(
                    read_operand::<4>(code, &mut cursor, pc, opcode)?,
                )),
                opcodes::PUSH_STRING => Instruction::PushString(u16::from_le_bytes(
                    read_operand::<2>(code, &mut cursor, pc, opcode)?,
                )),
                opcodes::LOAD_LOCAL => {
                    Instruction::LoadLocal(read_operand::<1>(code, &mut cursor, pc, opcode)?[0])
                }
                opcodes::STORE_LOCAL => {
                    Instruction::StoreLocal(read_operand::<1>(code, &mut cursor, pc, opcode)?[0])
                }
                opcodes::LOAD_GLOBAL => Instruction::LoadGlobal(u16::from_le_bytes(
                    read_operand::<2>(code, &mut cursor, pc, opcode)?,
                )),
                opcodes::STORE_GLOBAL => Instruction::StoreGlobal(u16::from_le_bytes(
                    read_operand::<2>(code, &mut cursor, pc, opcode)?,
                )),
                opcodes::ADD => Instruction::Add,
                opcodes::SUB => Instruction::Sub,
                opcodes::MUL => Instruction::Mul,
                opcodes::DIV => Instruction::Div,
                opcodes::EQ => Instruction::Eq,
                opcodes::NE => Instruction::Ne,
                opcodes::LT => Instruction::Lt,
                opcodes::LE => Instruction::Le,
                opcodes::GT => Instruction::Gt,
                opcodes::GE => Instruction::Ge,
                opcodes::JUMP => Instruction::Jump(i32::from_le_bytes(read_operand::<4>(
                    code,
                    &mut cursor,
                    pc,
                    opcode,
                )?)),
                opcodes::JUMP_IF_FALSE => Instruction::JumpIfFalse(i32::from_le_bytes(
                    read_operand::<4>(code, &mut cursor, pc, opcode)?,
                )),
                opcodes::CALL_NATIVE => {
                    let index =
                        u16::from_le_bytes(read_operand::<2>(code, &mut cursor, pc, opcode)?);
                    let argc = read_operand::<1>(code, &mut cursor, pc, opcode)?[0];
                    Instruction::CallNative { index, argc }
                }
                opcodes::RETURN => Instruction::Return,
                opcodes::WAIT => Instruction::Wait,
                other => return Err(ScriptError::InvalidOpcode(other)),
            };
        Ok((instruction, cursor))
    }
}

fn read_operand<const N: usize>(
    code: &[u8],
    cursor: &mut usize,
    pc: usize,
    opcode: u8,
) -> Result<[u8; N], ScriptError> {
    let end = cursor
        .checked_add(N)
        .ok_or(ScriptError::TruncatedInstruction { pc, opcode })?;
    let bytes = code
        .get(*cursor..end)
        .ok_or(ScriptError::TruncatedInstruction { pc, opcode })?;
    let mut out = [0u8; N];
    out.copy_from_slice(bytes);
    *cursor = end;
    Ok(out)
}

/// Assembles [`ScriptProgram`]s for tests and tooling.
#[derive(Debug, Clone, Default)]
pub struct ScriptProgramBuilder {
    globals: u16,
    locals: u16,
    code: Vec<u8>,
    strings: Vec<String>,
    natives: Vec<NativeDef>,
}

impl ScriptProgramBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the number of global slots the program expects.
    pub fn globals(mut self, count: u16) -> Self {
        self.globals = count;
        self
    }

    /// Sets the number of local slots the program expects.
    pub fn locals(mut self, count: u16) -> Self {
        self.locals = count;
        self
    }

    /// Adds a string to the static string table and returns its index.
    pub fn string(&mut self, value: impl Into<String>) -> u16 {
        let index = u16::try_from(self.strings.len()).expect("string table exceeds u16 indices");
        self.strings.push(value.into());
        index
    }

    /// Adds a native declaration and returns its table index.
    pub fn native(&mut self, name: impl Into<String>, arity: u8) -> u16 {
        let index = u16::try_from(self.natives.len()).expect("native table exceeds u16 indices");
        self.natives.push(NativeDef {
            name: name.into(),
            arity,
        });
        index
    }

    /// Appends one instruction to the code section.
    pub fn emit(&mut self, instruction: Instruction) -> &mut Self {
        instruction.encode(&mut self.code);
        self
    }

    /// Current length of the code section, usable for computing jump offsets.
    pub fn position(&self) -> usize {
        self.code.len()
    }

    /// Builds the program from the accumulated sections.
    pub fn build(&self) -> ScriptProgram {
        ScriptProgram {
            globals: self.globals,
            locals: self.locals,
            code: self.code.clone(),
            strings: self.strings.clone(),
            natives: self.natives.clone(),
        }
    }
}

/// Shared state handed to a native callback.
pub struct NativeContext<'a> {
    /// Arguments popped from the VM stack, in push order.
    pub args: &'a [ScriptValue],
    /// Global slots of the calling VM.
    pub globals: &'a mut [ScriptValue],
    /// Engine script context (time, events, string globals).
    pub context: &'a mut ScriptContext,
    return_value: Option<ScriptValue>,
}

impl<'a> NativeContext<'a> {
    /// Returns argument `index`, failing when the native got too few arguments.
    pub fn arg(&self, index: usize) -> Result<&ScriptValue, ScriptError> {
        self.args.get(index).ok_or_else(|| {
            ScriptError::NativeError(format!(
                "native received {} argument(s), requested index {index}",
                self.args.len()
            ))
        })
    }

    /// Returns argument `index` as an integer.
    pub fn int_arg(&self, index: usize) -> Result<i64, ScriptError> {
        self.arg(index)?
            .as_int()
            .ok_or_else(|| ScriptError::NativeError(format!("argument {index} is not numeric")))
    }

    /// Returns argument `index` as a float.
    pub fn float_arg(&self, index: usize) -> Result<f32, ScriptError> {
        self.arg(index)?
            .as_float()
            .ok_or_else(|| ScriptError::NativeError(format!("argument {index} is not numeric")))
    }

    /// Returns argument `index` as a string slice.
    pub fn string_arg(&self, index: usize) -> Result<&str, ScriptError> {
        self.arg(index)?
            .as_str()
            .ok_or_else(|| ScriptError::NativeError(format!("argument {index} is not a string")))
    }

    /// Sets the value the native pushes back onto the VM stack.
    pub fn set_return(&mut self, value: impl Into<ScriptValue>) {
        self.return_value = Some(value.into());
    }

    /// Reads a global slot of the calling VM.
    pub fn global(&self, index: usize) -> Option<&ScriptValue> {
        self.globals.get(index)
    }

    /// Writes a global slot of the calling VM.
    pub fn set_global(
        &mut self,
        index: usize,
        value: impl Into<ScriptValue>,
    ) -> Result<(), ScriptError> {
        let slot = self
            .globals
            .get_mut(index)
            .ok_or(ScriptError::BadGlobalIndex(index))?;
        *slot = value.into();
        Ok(())
    }

    /// Emits an engine event from inside a native.
    pub fn emit_event(&mut self, event: impl Into<String>) {
        self.context.emit_event(event);
    }

    fn take_return(&mut self) -> Option<ScriptValue> {
        self.return_value.take()
    }
}

type NativeCallback =
    dyn for<'a, 'b> Fn(&'a mut NativeContext<'b>) -> Result<(), ScriptError> + Send + Sync;

struct RegisteredNative {
    arity: u8,
    callback: Arc<NativeCallback>,
}

/// Registry mapping native names to Rust callbacks.
#[derive(Default)]
pub struct NativeRegistry {
    natives: HashMap<String, RegisteredNative>,
}

impl NativeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a native callback under `name` with the declared argument count.
    pub fn register<F>(&mut self, name: impl Into<String>, arity: u8, callback: F) -> &mut Self
    where
        F: for<'a, 'b> Fn(&'a mut NativeContext<'b>) -> Result<(), ScriptError>
            + Send
            + Sync
            + 'static,
    {
        self.natives.insert(
            name.into(),
            RegisteredNative {
                arity,
                callback: Arc::new(callback),
            },
        );
        self
    }

    /// Returns whether a native with this name is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.natives.contains_key(name)
    }

    /// Number of registered natives.
    pub fn len(&self) -> usize {
        self.natives.len()
    }

    /// Returns whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.natives.is_empty()
    }

    fn resolve(&self, name: &str) -> Option<(u8, Arc<NativeCallback>)> {
        self.natives
            .get(name)
            .map(|native| (native.arity, Arc::clone(&native.callback)))
    }
}

impl std::fmt::Debug for NativeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeRegistry")
            .field("natives", &self.natives.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Lifecycle state of a bytecode VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmStatus {
    /// Created but not executed yet.
    Ready,
    /// Currently executing instructions.
    Running,
    /// Yielded on a `wait` instruction; resumes on a later tick.
    Waiting,
    /// Hit `return` or a terminal error.
    Finished,
}

/// A bytecode thread executing a [`ScriptProgram`] on top of the fiber scheduler.
#[derive(Debug)]
pub struct ScriptVm {
    program: ScriptProgram,
    registry: NativeRegistry,
    pc: usize,
    stack: Vec<ScriptValue>,
    locals: Vec<ScriptValue>,
    globals: Vec<ScriptValue>,
    status: VmStatus,
    last_error: Option<ScriptError>,
    max_stack: usize,
    instruction_budget: u32,
    instructions_executed: u64,
}

impl ScriptVm {
    /// Creates a VM for `program`, resolving natives against `registry` at call time.
    pub fn new(program: ScriptProgram, registry: NativeRegistry) -> Self {
        let locals = vec![ScriptValue::Int(0); program.locals as usize];
        let globals = vec![ScriptValue::Int(0); program.globals as usize];
        Self {
            program,
            registry,
            pc: 0,
            stack: Vec::new(),
            locals,
            globals,
            status: VmStatus::Ready,
            last_error: None,
            max_stack: DEFAULT_STACK_LIMIT,
            instruction_budget: DEFAULT_INSTRUCTION_BUDGET,
            instructions_executed: 0,
        }
    }

    /// Overrides the operand stack limit.
    pub fn with_max_stack(mut self, max_stack: usize) -> Self {
        self.max_stack = max_stack.max(1);
        self
    }

    /// Overrides the per-tick instruction budget.
    pub fn with_instruction_budget(mut self, budget: u32) -> Self {
        self.instruction_budget = budget;
        self
    }

    pub fn program(&self) -> &ScriptProgram {
        &self.program
    }

    pub fn status(&self) -> VmStatus {
        self.status
    }

    pub fn pc(&self) -> usize {
        self.pc
    }

    /// Operand stack contents, bottom first.
    pub fn stack(&self) -> &[ScriptValue] {
        &self.stack
    }

    /// Local frame contents.
    pub fn locals(&self) -> &[ScriptValue] {
        &self.locals
    }

    /// Global frame contents.
    pub fn globals(&self) -> &[ScriptValue] {
        &self.globals
    }

    /// Error raised by the most recent run, if any.
    pub fn last_error(&self) -> Option<&ScriptError> {
        self.last_error.as_ref()
    }

    /// Total number of instructions executed over the VM's lifetime.
    pub fn instructions_executed(&self) -> u64 {
        self.instructions_executed
    }

    /// Runs until `wait`, `return` or the configured instruction budget is exhausted.
    pub fn run(&mut self, context: &mut ScriptContext) -> Result<VmStatus, ScriptError> {
        let budget = self.instruction_budget;
        self.run_with_budget(context, budget)
    }

    /// Runs with an explicit instruction budget for this call.
    pub fn run_with_budget(
        &mut self,
        context: &mut ScriptContext,
        budget: u32,
    ) -> Result<VmStatus, ScriptError> {
        let result = self.execute(context, budget);
        if let Err(error) = &result {
            self.last_error = Some(error.clone());
        }
        result
    }

    /// Advances the VM by one fiber tick and maps its state onto the fiber protocol.
    pub fn tick(&mut self, context: &mut ScriptContext) -> ScriptYield {
        match self.run(context) {
            Ok(VmStatus::Waiting) => ScriptYield::WaitFrames(1),
            Ok(VmStatus::Finished) => ScriptYield::Done,
            Ok(VmStatus::Ready | VmStatus::Running) => ScriptYield::Yield,
            Err(error) => {
                self.last_error = Some(error);
                self.status = VmStatus::Finished;
                ScriptYield::Done
            }
        }
    }

    fn execute(
        &mut self,
        context: &mut ScriptContext,
        budget: u32,
    ) -> Result<VmStatus, ScriptError> {
        if self.status == VmStatus::Finished {
            return Ok(VmStatus::Finished);
        }
        self.status = VmStatus::Running;
        let mut executed: u32 = 0;

        loop {
            if executed >= budget {
                return Err(ScriptError::BudgetExhausted { limit: budget });
            }

            let (instruction, next_pc) = Instruction::decode(&self.program.code, self.pc)?;
            executed += 1;
            self.instructions_executed += 1;
            self.pc = next_pc;

            match instruction {
                Instruction::PushInt(value) => self.push(ScriptValue::Int(value))?,
                Instruction::PushFloat(value) => self.push(ScriptValue::Float(value))?,
                Instruction::PushString(index) => {
                    let value = self
                        .program
                        .strings
                        .get(index as usize)
                        .cloned()
                        .ok_or(ScriptError::BadStringIndex(index as usize))?;
                    self.push(ScriptValue::Str(value))?;
                }
                Instruction::LoadLocal(index) => {
                    let value = self
                        .locals
                        .get(index as usize)
                        .cloned()
                        .ok_or(ScriptError::BadLocalIndex(index as usize))?;
                    self.push(value)?;
                }
                Instruction::StoreLocal(index) => {
                    let value = self.pop("store_local")?;
                    let slot = self
                        .locals
                        .get_mut(index as usize)
                        .ok_or(ScriptError::BadLocalIndex(index as usize))?;
                    *slot = value;
                }
                Instruction::LoadGlobal(index) => {
                    let value = self
                        .globals
                        .get(index as usize)
                        .cloned()
                        .ok_or(ScriptError::BadGlobalIndex(index as usize))?;
                    self.push(value)?;
                }
                Instruction::StoreGlobal(index) => {
                    let value = self.pop("store_global")?;
                    let slot = self
                        .globals
                        .get_mut(index as usize)
                        .ok_or(ScriptError::BadGlobalIndex(index as usize))?;
                    *slot = value;
                }
                Instruction::Add => self.arithmetic(ArithOp::Add)?,
                Instruction::Sub => self.arithmetic(ArithOp::Sub)?,
                Instruction::Mul => self.arithmetic(ArithOp::Mul)?,
                Instruction::Div => self.arithmetic(ArithOp::Div)?,
                Instruction::Eq => self.compare(CompareOp::Eq)?,
                Instruction::Ne => self.compare(CompareOp::Ne)?,
                Instruction::Lt => self.compare(CompareOp::Lt)?,
                Instruction::Le => self.compare(CompareOp::Le)?,
                Instruction::Gt => self.compare(CompareOp::Gt)?,
                Instruction::Ge => self.compare(CompareOp::Ge)?,
                Instruction::Jump(offset) => {
                    self.pc = self.jump_target(next_pc, offset)?;
                }
                Instruction::JumpIfFalse(offset) => {
                    let condition = self.pop("jump_if_false")?;
                    if !condition.is_truthy() {
                        self.pc = self.jump_target(next_pc, offset)?;
                    }
                }
                Instruction::CallNative { index, argc } => {
                    self.call_native(context, index, argc)?
                }
                Instruction::Return => {
                    self.status = VmStatus::Finished;
                    return Ok(VmStatus::Finished);
                }
                Instruction::Wait => {
                    self.status = VmStatus::Waiting;
                    return Ok(VmStatus::Waiting);
                }
            }
        }
    }

    fn jump_target(&self, base: usize, offset: i32) -> Result<usize, ScriptError> {
        let target = base as i64 + i64::from(offset);
        if target < 0 || target as usize >= self.program.code.len() {
            return Err(ScriptError::InvalidJump(offset));
        }
        Ok(target as usize)
    }

    fn push(&mut self, value: ScriptValue) -> Result<(), ScriptError> {
        if self.stack.len() >= self.max_stack {
            return Err(ScriptError::StackOverflow {
                limit: self.max_stack,
            });
        }
        self.stack.push(value);
        Ok(())
    }

    fn pop(&mut self, opcode: &'static str) -> Result<ScriptValue, ScriptError> {
        self.stack.pop().ok_or(ScriptError::StackUnderflow {
            opcode,
            needed: 1,
            available: 0,
        })
    }

    fn pop_two(&mut self, opcode: &'static str) -> Result<(ScriptValue, ScriptValue), ScriptError> {
        if self.stack.len() < 2 {
            return Err(ScriptError::StackUnderflow {
                opcode,
                needed: 2,
                available: self.stack.len(),
            });
        }
        let right = self.pop(opcode)?;
        let left = self.pop(opcode)?;
        Ok((left, right))
    }

    fn arithmetic(&mut self, op: ArithOp) -> Result<(), ScriptError> {
        let (left, right) = self.pop_two(op.name())?;
        let result = match (&left, &right) {
            (ScriptValue::Int(a), ScriptValue::Int(b)) => {
                let (a, b) = (*a, *b);
                ScriptValue::Int(match op {
                    ArithOp::Add => a.wrapping_add(b),
                    ArithOp::Sub => a.wrapping_sub(b),
                    ArithOp::Mul => a.wrapping_mul(b),
                    ArithOp::Div => {
                        if b == 0 {
                            return Err(ScriptError::DivisionByZero);
                        }
                        a.wrapping_div(b)
                    }
                })
            }
            _ => {
                let a = left.as_float().ok_or(ScriptError::TypeMismatch {
                    opcode: op.name(),
                    expected: "number",
                })?;
                let b = right.as_float().ok_or(ScriptError::TypeMismatch {
                    opcode: op.name(),
                    expected: "number",
                })?;
                ScriptValue::Float(match op {
                    ArithOp::Add => a + b,
                    ArithOp::Sub => a - b,
                    ArithOp::Mul => a * b,
                    ArithOp::Div => {
                        if b == 0.0 {
                            return Err(ScriptError::DivisionByZero);
                        }
                        a / b
                    }
                })
            }
        };
        self.push(result)
    }

    fn compare(&mut self, op: CompareOp) -> Result<(), ScriptError> {
        let (left, right) = self.pop_two(op.name())?;
        let ordering = match (&left, &right) {
            (ScriptValue::Int(a), ScriptValue::Int(b)) => Some(a.cmp(b)),
            (ScriptValue::Float(a), ScriptValue::Float(b)) => a.partial_cmp(b),
            (ScriptValue::Int(a), ScriptValue::Float(b)) => (*a as f32).partial_cmp(b),
            (ScriptValue::Float(a), ScriptValue::Int(b)) => a.partial_cmp(&(*b as f32)),
            (ScriptValue::Str(a), ScriptValue::Str(b)) => Some(a.cmp(b)),
            _ => {
                return Err(ScriptError::TypeMismatch {
                    opcode: op.name(),
                    expected: "comparable values",
                })
            }
        };
        let result = match op {
            CompareOp::Eq => ordering == Some(std::cmp::Ordering::Equal),
            CompareOp::Ne => ordering != Some(std::cmp::Ordering::Equal),
            CompareOp::Lt => ordering == Some(std::cmp::Ordering::Less),
            CompareOp::Le => matches!(
                ordering,
                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
            ),
            CompareOp::Gt => ordering == Some(std::cmp::Ordering::Greater),
            CompareOp::Ge => matches!(
                ordering,
                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
            ),
        };
        self.push(ScriptValue::Int(if result { 1 } else { 0 }))
    }

    fn call_native(
        &mut self,
        context: &mut ScriptContext,
        index: u16,
        argc: u8,
    ) -> Result<(), ScriptError> {
        let native = self
            .program
            .natives
            .get(index as usize)
            .ok_or(ScriptError::BadNativeIndex(index as usize))?;
        let name = native.name.clone();
        let declared_arity = native.arity;

        if argc != declared_arity {
            return Err(ScriptError::ArityMismatch {
                native: name,
                expected: declared_arity,
                got: argc,
            });
        }
        let (arity, callback) =
            self.registry
                .resolve(&name)
                .ok_or_else(|| ScriptError::UnknownNative {
                    index,
                    name: name.clone(),
                })?;
        if argc != arity {
            return Err(ScriptError::ArityMismatch {
                native: name,
                expected: arity,
                got: argc,
            });
        }
        if self.stack.len() < argc as usize {
            return Err(ScriptError::StackUnderflow {
                opcode: "call_native",
                needed: argc as usize,
                available: self.stack.len(),
            });
        }

        let args = self.stack.split_off(self.stack.len() - argc as usize);
        let mut native_context = NativeContext {
            args: &args,
            globals: &mut self.globals,
            context,
            return_value: None,
        };
        callback(&mut native_context)?;
        if let Some(value) = native_context.take_return() {
            self.push(value)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
}

impl ArithOp {
    fn name(self) -> &'static str {
        match self {
            ArithOp::Add => "add",
            ArithOp::Sub => "sub",
            ArithOp::Mul => "mul",
            ArithOp::Div => "div",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    fn name(self) -> &'static str {
        match self {
            CompareOp::Eq => "eq",
            CompareOp::Ne => "ne",
            CompareOp::Lt => "lt",
            CompareOp::Le => "le",
            CompareOp::Gt => "gt",
            CompareOp::Ge => "ge",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn run_vm(program: ScriptProgram, registry: NativeRegistry) -> (ScriptVm, ScriptContext) {
        let mut vm = ScriptVm::new(program, registry);
        let mut context = ScriptContext::new();
        let status = vm.run(&mut context).expect("script should complete");
        assert_eq!(status, VmStatus::Finished);
        (vm, context)
    }

    fn emit(builder: &mut ScriptProgramBuilder, instructions: &[Instruction]) {
        for instruction in instructions {
            builder.emit(instruction.clone());
        }
    }

    #[test]
    fn arithmetic_program_evaluates_expression() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushInt(7),
                Instruction::PushInt(5),
                Instruction::Sub,
                Instruction::PushInt(6),
                Instruction::Mul,
                Instruction::PushInt(4),
                Instruction::Div,
                Instruction::Return,
            ],
        );

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        assert_eq!(vm.stack(), &[ScriptValue::Int(3)]);
    }

    #[test]
    fn float_arithmetic_mixes_with_integers() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushFloat(1.5),
                Instruction::PushInt(2),
                Instruction::Mul,
                Instruction::PushFloat(0.5),
                Instruction::Add,
                Instruction::Return,
            ],
        );

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        assert_eq!(vm.stack(), &[ScriptValue::Float(3.5)]);
    }

    #[test]
    fn loop_with_backward_jump_accumulates() {
        let mut builder = ScriptProgramBuilder::new().locals(2);
        emit(
            &mut builder,
            &[
                Instruction::PushInt(0),
                Instruction::StoreLocal(0),
                Instruction::PushInt(5),
                Instruction::StoreLocal(1),
            ],
        );

        let head = builder.position();
        emit(
            &mut builder,
            &[
                Instruction::LoadLocal(0),
                Instruction::LoadLocal(1),
                Instruction::Add,
                Instruction::StoreLocal(0),
                Instruction::LoadLocal(1),
                Instruction::PushInt(1),
                Instruction::Sub,
                Instruction::StoreLocal(1),
                Instruction::LoadLocal(1),
                Instruction::PushInt(0),
                Instruction::Eq,
            ],
        );

        let jump_position = builder.position();
        let offset =
            head as i64 - (jump_position + Instruction::JumpIfFalse(0).encoded_len()) as i64;
        builder.emit(Instruction::JumpIfFalse(offset as i32));
        builder.emit(Instruction::LoadLocal(0));
        builder.emit(Instruction::Return);

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        assert_eq!(vm.stack(), &[ScriptValue::Int(15)]);
    }

    #[test]
    fn string_table_and_global_slots_round_trip() {
        let mut builder = ScriptProgramBuilder::new().globals(1);
        let message = builder.string("mission_started");
        emit(
            &mut builder,
            &[
                Instruction::PushString(message),
                Instruction::StoreGlobal(0),
                Instruction::LoadGlobal(0),
                Instruction::Return,
            ],
        );

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        assert_eq!(vm.stack(), &[ScriptValue::Str("mission_started".into())]);
        assert_eq!(vm.globals(), &[ScriptValue::Str("mission_started".into())]);
    }

    #[test]
    fn native_reads_arguments_and_writes_script_state() {
        let mut builder = ScriptProgramBuilder::new().globals(1);
        let native = builder.native("record", 1);
        emit(
            &mut builder,
            &[
                Instruction::PushInt(21),
                Instruction::CallNative {
                    index: native,
                    argc: 1,
                },
                Instruction::Return,
            ],
        );

        let mut registry = NativeRegistry::new();
        registry.register("record", 1, |ctx: &mut NativeContext<'_>| {
            let value = ctx.int_arg(0)?;
            ctx.set_global(0, value * 2)?;
            ctx.emit_event(format!("recorded:{value}"));
            ctx.set_return(value * 2);
            Ok(())
        });

        let mut vm = ScriptVm::new(builder.build(), registry);
        let mut context = ScriptContext::new();
        assert_eq!(
            vm.run(&mut context).expect("native call"),
            VmStatus::Finished
        );
        assert_eq!(vm.globals(), &[ScriptValue::Int(42)]);
        assert_eq!(vm.stack(), &[ScriptValue::Int(42)]);
        assert_eq!(context.triggered_events, vec!["recorded:21".to_string()]);
    }

    #[test]
    fn unknown_native_is_rejected() {
        let mut builder = ScriptProgramBuilder::new();
        let index = builder.native("missing", 0);
        builder.emit(Instruction::CallNative { index, argc: 0 });

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let error = vm
            .run(&mut ScriptContext::new())
            .expect_err("unknown native");
        assert_eq!(
            error,
            ScriptError::UnknownNative {
                index,
                name: "missing".to_string()
            }
        );
    }

    #[test]
    fn wait_suspends_and_resumes() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushInt(1),
                Instruction::Wait,
                Instruction::PushInt(2),
                Instruction::Add,
                Instruction::Return,
            ],
        );

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();

        assert_eq!(
            vm.run(&mut context).expect("first slice"),
            VmStatus::Waiting
        );
        assert_eq!(vm.stack(), &[ScriptValue::Int(1)]);
        assert_eq!(
            vm.run(&mut context).expect("resumed slice"),
            VmStatus::Finished
        );
        assert_eq!(vm.stack(), &[ScriptValue::Int(3)]);
    }

    #[test]
    fn vm_fiber_waits_between_frames() {
        let mut builder = ScriptProgramBuilder::new().globals(1);
        let bump = builder.native("bump", 0);
        emit(
            &mut builder,
            &[
                Instruction::CallNative {
                    index: bump,
                    argc: 0,
                },
                Instruction::Wait,
                Instruction::CallNative {
                    index: bump,
                    argc: 0,
                },
                Instruction::Return,
            ],
        );

        let counter = Arc::new(Mutex::new(0i64));
        let counter_for_native = Arc::clone(&counter);
        let mut registry = NativeRegistry::new();
        registry.register("bump", 0, move |ctx: &mut NativeContext<'_>| {
            let mut count = counter_for_native.lock().expect("counter lock");
            *count += 1;
            ctx.set_global(0, *count)?;
            Ok(())
        });

        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm("Waiter", ScriptVm::new(builder.build(), registry));

        manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 1);
        assert_eq!(
            manager.vm(id).expect("vm fiber").globals(),
            &[ScriptValue::Int(1)]
        );

        manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 0);
        assert_eq!(*counter.lock().expect("counter lock"), 2);
    }

    #[test]
    fn closure_fibers_still_schedule() {
        let mut manager = ScriptManager::new();
        let mut steps = 0;
        manager.spawn_fiber("Legacy", move |_ctx: &mut ScriptContext| {
            steps += 1;
            if steps >= 2 {
                ScriptYield::Done
            } else {
                ScriptYield::WaitFrames(1)
            }
        });

        manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 1);
        manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 0);
    }

    #[test]
    fn invalid_opcode_is_rejected() {
        let program = ScriptProgram {
            code: vec![0xFE],
            ..ScriptProgram::default()
        };
        let mut vm = ScriptVm::new(program, NativeRegistry::new());

        let error = vm
            .run(&mut ScriptContext::new())
            .expect_err("invalid opcode");
        assert_eq!(error, ScriptError::InvalidOpcode(0xFE));
        assert_eq!(vm.last_error(), Some(&ScriptError::InvalidOpcode(0xFE)));
    }

    #[test]
    fn stack_underflow_is_rejected() {
        let mut builder = ScriptProgramBuilder::new();
        emit(&mut builder, &[Instruction::PushInt(1), Instruction::Add]);

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let error = vm.run(&mut ScriptContext::new()).expect_err("underflow");
        assert_eq!(
            error,
            ScriptError::StackUnderflow {
                opcode: "add",
                needed: 2,
                available: 1
            }
        );
    }

    #[test]
    fn stack_limit_is_enforced() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushInt(1),
                Instruction::PushInt(2),
                Instruction::PushInt(3),
            ],
        );

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new()).with_max_stack(2);
        let error = vm.run(&mut ScriptContext::new()).expect_err("stack limit");
        assert_eq!(error, ScriptError::StackOverflow { limit: 2 });
    }

    #[test]
    fn instruction_budget_stops_infinite_loop() {
        let mut builder = ScriptProgramBuilder::new();
        let head = builder.position();
        let jump_position = builder.position();
        let offset = head as i64 - (jump_position + Instruction::Jump(0).encoded_len()) as i64;
        builder.emit(Instruction::Jump(offset as i32));

        let mut vm =
            ScriptVm::new(builder.build(), NativeRegistry::new()).with_instruction_budget(8);
        let error = vm.run(&mut ScriptContext::new()).expect_err("budget");
        assert_eq!(error, ScriptError::BudgetExhausted { limit: 8 });
        assert_eq!(vm.instructions_executed(), 8);
    }

    #[test]
    fn program_container_round_trips() {
        let mut builder = ScriptProgramBuilder::new().globals(2).locals(1);
        let message = builder.string("hello");
        let noop = builder.native("noop", 0);
        emit(
            &mut builder,
            &[
                Instruction::PushString(message),
                Instruction::CallNative {
                    index: noop,
                    argc: 0,
                },
                Instruction::Return,
            ],
        );

        let program = builder.build();
        let bytes = program.to_bytes();
        assert_eq!(&bytes[..4], &SCRIPT_MAGIC[..]);
        assert_eq!(
            ScriptProgram::from_bytes(&bytes).expect("round trip"),
            program
        );
    }

    #[test]
    fn program_container_rejects_bad_magic() {
        let error = ScriptProgram::from_bytes(b"NOPE").expect_err("bad magic");
        assert_eq!(error, ScriptFormatError::BadMagic(*b"NOPE"));
    }

    #[test]
    fn program_container_rejects_truncated_data() {
        let error = ScriptProgram::from_bytes(b"OWSC\x01").expect_err("truncated");
        assert_eq!(error, ScriptFormatError::Truncated);
    }
}
