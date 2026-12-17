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

/// Clamps a duration to a finite, non-negative number of seconds.
fn sanitize_seconds(seconds: f32) -> f32 {
    if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    }
}

/// Shared execution context passed to script steps (RAGE script globals & engine events).
///
/// `get_global` returns `0` for unknown keys, so a `WaitUntilCondition` on a
/// misspelled or never-set key waits indefinitely by design; hosts that need a
/// timeout must set the global or terminate the fiber themselves (VM2-10).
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

impl FiberWaitCondition {
    /// Builds the fiber-side condition matching a VM wait snapshot.
    fn from_wait(wait: &ScriptWaitSnapshot) -> Self {
        match wait {
            ScriptWaitSnapshot::Frames(frames) => Self::Frames(*frames),
            ScriptWaitSnapshot::Seconds(seconds) => Self::Seconds(sanitize_seconds(*seconds)),
            ScriptWaitSnapshot::Until(key) => {
                let predicate_key = key.clone();
                Self::Predicate(Box::new(move |ctx: &ScriptContext| {
                    ctx.get_global(&predicate_key) != 0
                }))
            }
        }
    }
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

    /// Restores a VM snapshot and resynchronizes this fiber's wait state with it.
    ///
    /// Use this instead of [`ScriptFiber::vm_mut`] followed by
    /// [`ScriptVm::restore_snapshot`]: the bare VM restore cannot update the
    /// fiber's private wait condition, so the next fiber tick could overwrite
    /// the restored wait or resume past it (VM-W1).
    ///
    /// Fails with [`ScriptError::InvalidSnapshot`] when this fiber is not
    /// backed by a bytecode VM or the snapshot is invalid. A failed restore
    /// leaves the fiber unchanged.
    pub fn restore_vm_snapshot(
        &mut self,
        snapshot: &ScriptVmSnapshot,
    ) -> Result<(), ScriptError> {
        let FiberBody::Vm(vm) = &mut self.body else {
            return Err(ScriptError::InvalidSnapshot(
                "fiber is not backed by a bytecode VM".to_string(),
            ));
        };
        vm.restore_snapshot(snapshot)?;
        self.wait_condition = match (&snapshot.status, &snapshot.wait) {
            (VmStatus::Waiting, Some(wait)) => FiberWaitCondition::from_wait(wait),
            _ => FiberWaitCondition::None,
        };
        self.is_finished = snapshot.status == VmStatus::Finished;
        Ok(())
    }

    /// Evaluates waiting conditions and executes one step if ready.
    ///
    /// While a VM fiber waits, the VM's retained wait record is kept in sync
    /// with the live remaining wait, so a snapshot taken at any point reports
    /// the exact remainder instead of losing it (VM2-01).
    pub fn tick(&mut self, ctx: &mut ScriptContext) {
        if self.is_finished {
            return;
        }

        // Adopt the VM's retained wait as this fiber's condition. A snapshot
        // restored behind the fiber's back (for example through `vm_mut`)
        // otherwise leaves a stale timer that overwrites the restored wait on
        // the next tick - or resumes past a restored `Until` whose global was
        // never set (VM-W1).
        if let FiberBody::Vm(vm) = &self.body {
            self.wait_condition = match &vm.active_wait {
                Some(wait) => FiberWaitCondition::from_wait(wait),
                None => FiberWaitCondition::None,
            };
            if vm.status == VmStatus::Finished {
                self.is_finished = true;
                return;
            }
        }

        let mut ready = false;
        let mut remaining = None;
        match &mut self.wait_condition {
            FiberWaitCondition::None => ready = true,
            FiberWaitCondition::Frames(frames) => {
                if *frames <= 1 {
                    ready = true;
                } else {
                    *frames -= 1;
                    remaining = Some(ScriptWaitSnapshot::Frames(*frames));
                }
            }
            FiberWaitCondition::Seconds(secs) => {
                if !secs.is_finite() {
                    *secs = 0.0;
                }
                // `ScriptContext::delta_time` is public: sanitize it exactly
                // like the VM does, or a NaN/negative delta poisons the timer
                // into a wait that never elapses and cannot be snapshotted.
                *secs -= sanitize_seconds(ctx.delta_time);
                if *secs <= 0.0 {
                    ready = true;
                } else {
                    remaining = Some(ScriptWaitSnapshot::Seconds(*secs));
                }
            }
            FiberWaitCondition::Predicate(pred) => ready = pred(ctx),
        }

        if ready {
            let had_condition = !matches!(self.wait_condition, FiberWaitCondition::None);
            self.wait_condition = FiberWaitCondition::None;
            let outcome = match &mut self.body {
                FiberBody::Closure(step_fn) => step_fn(ctx),
                FiberBody::Vm(vm) => {
                    if had_condition {
                        // The fiber's own timer/predicate says the wait is over.
                        vm.clear_active_wait();
                    }
                    // Without a fiber condition the VM re-checks its retained
                    // wait itself, so a bare `tick` never resumes past it.
                    vm.tick(ctx)
                }
            };
            match outcome {
                ScriptYield::Yield => {
                    self.wait_condition = FiberWaitCondition::None;
                }
                ScriptYield::WaitFrames(f) => {
                    self.wait_condition = FiberWaitCondition::Frames(f);
                }
                ScriptYield::WaitSeconds(s) => {
                    self.wait_condition = FiberWaitCondition::Seconds(sanitize_seconds(s));
                }
                ScriptYield::WaitUntil(pred) => {
                    self.wait_condition = FiberWaitCondition::Predicate(pred);
                }
                ScriptYield::Done => {
                    self.is_finished = true;
                }
            }
        } else if let Some(remaining) = remaining {
            if let FiberBody::Vm(vm) = &mut self.body {
                vm.set_active_wait(remaining);
            }
        }
    }
}

/// A fiber that finished during one [`ScriptManager::update`] call.
///
/// The manager drops finished fibers at the end of the tick, so this report is
/// the last chance to observe a faulted VM's [`ScriptVm::last_error`]. Closure
/// fibers and VMs that ended cleanly report `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedFiber {
    /// Id the fiber was spawned with.
    pub id: u32,
    /// Name the fiber was spawned with.
    pub name: String,
    /// Error that ended the fiber's VM, if it faulted.
    pub last_error: Option<ScriptError>,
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
    ///
    /// Returns one [`FinishedFiber`] per fiber that finished during this call,
    /// in tick order, just before dropping it. This is the only place a faulted
    /// VM fiber's error survives: the fiber and its VM are gone afterwards.
    /// Callers that ignore the return value keep the previous behaviour.
    ///
    /// Non-finite or negative deltas are clamped to zero so they cannot poison
    /// timers or the accumulated simulation time.
    pub fn update(&mut self, dt: f32) -> Vec<FinishedFiber> {
        let dt = sanitize_seconds(dt);
        self.context.delta_time = dt;
        self.context.total_time += dt;
        self.context.frame_count += 1;
        self.context.triggered_events.clear();

        for fiber in &mut self.fibers {
            fiber.tick(&mut self.context);
        }

        // Clean up completed fibers, reporting them before they (and a VM's
        // last error) are dropped.
        let mut finished = Vec::new();
        self.fibers.retain(|fiber| {
            if fiber.is_finished {
                finished.push(FinishedFiber {
                    id: fiber.id,
                    name: fiber.name.clone(),
                    last_error: fiber.vm().and_then(|vm| vm.last_error().cloned()),
                });
                false
            } else {
                true
            }
        });
        finished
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

    /// Restores a VM snapshot into a live fiber, resynchronizing its wait state.
    ///
    /// Returns `None` when no fiber has `id`, otherwise the restore result
    /// (see [`ScriptFiber::restore_vm_snapshot`]). Prefer this over
    /// `vm_mut(id).restore_snapshot(...)` so a restored wait is not lost.
    pub fn restore_vm_snapshot(
        &mut self,
        id: u32,
        snapshot: &ScriptVmSnapshot,
    ) -> Option<Result<(), ScriptError>> {
        self.fibers
            .iter_mut()
            .find(|fiber| fiber.id == id)
            .map(|fiber| fiber.restore_vm_snapshot(snapshot))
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
/// Default maximum number of nested user-defined calls in a [`ScriptVm`].
pub const DEFAULT_CALL_DEPTH: usize = 64;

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
    /// A `call` targeted an address outside the code section.
    InvalidCallTarget(u32),
    /// A `call` passed more arguments than the callee frame declares locals.
    TooManyArguments { argc: usize, locals: usize },
    /// The call stack exceeded the configured maximum depth.
    CallDepthExceeded { limit: usize },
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
    /// A snapshot did not match the VM's program or stack configuration.
    InvalidSnapshot(String),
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
            ScriptError::InvalidCallTarget(target) => {
                write!(f, "invalid call target {target}")
            }
            ScriptError::TooManyArguments { argc, locals } => {
                write!(
                    f,
                    "call passed {argc} argument(s) but the frame declares {locals} local slot(s)"
                )
            }
            ScriptError::CallDepthExceeded { limit } => {
                write!(f, "call depth exceeded {limit} frame(s)")
            }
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
            ScriptError::InvalidSnapshot(reason) => write!(f, "invalid VM snapshot: {reason}"),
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
        self.encode_into(|bytes| out.extend_from_slice(bytes));
        out
    }

    // Serialize and hash the same byte stream, including version, constants
    // and native declarations. Snapshotting never needs a second code buffer.
    fn encode_into(&self, mut write: impl FnMut(&[u8])) {
        write(&SCRIPT_MAGIC);
        write(&SCRIPT_VERSION.to_le_bytes());
        write(&self.globals.to_le_bytes());
        write(&self.locals.to_le_bytes());

        write(&(self.strings.len() as u32).to_le_bytes());
        for string in &self.strings {
            write(&(string.len() as u32).to_le_bytes());
            write(string.as_bytes());
        }

        write(&(self.natives.len() as u32).to_le_bytes());
        for native in &self.natives {
            write(&(native.name.len() as u32).to_le_bytes());
            write(native.name.as_bytes());
            write(&[native.arity]);
        }

        write(&(self.code.len() as u32).to_le_bytes());
        write(&self.code);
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
    pub const CALL: u8 = 0x42;

    pub const CALL_NATIVE: u8 = 0x50;

    pub const RETURN: u8 = 0x60;
    pub const WAIT: u8 = 0x61;
    pub const RET: u8 = 0x62;
    pub const WAIT_SECONDS: u8 = 0x63;
    pub const WAIT_UNTIL: u8 = 0x64;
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
    /// `0x42`: call the function at absolute code address `target` with `argc`
    /// arguments popped from the stack into the callee's first local slots.
    Call { target: u32, argc: u8 },
    /// `0x50`: call native table entry `index` with `argc` arguments.
    CallNative { index: u16, argc: u8 },
    /// `0x60`: finish the thread.
    Return,
    /// `0x61`: yield the fiber for one frame.
    Wait,
    /// `0x62`: return from the current call frame, or finish the thread at the
    /// top level. Values left on the operand stack survive the return.
    Ret,
    /// `0x63`: pop a float and yield the fiber for that many seconds.
    WaitSeconds,
    /// `0x64`: pop a string naming a [`ScriptContext`] global and yield until
    /// that global is non-zero.
    WaitUntilCondition,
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
            Instruction::Call { target, argc } => {
                out.push(opcodes::CALL);
                out.extend_from_slice(&target.to_le_bytes());
                out.push(*argc);
            }
            Instruction::CallNative { index, argc } => {
                out.push(opcodes::CALL_NATIVE);
                out.extend_from_slice(&index.to_le_bytes());
                out.push(*argc);
            }
            Instruction::Return => out.push(opcodes::RETURN),
            Instruction::Wait => out.push(opcodes::WAIT),
            Instruction::Ret => out.push(opcodes::RET),
            Instruction::WaitSeconds => out.push(opcodes::WAIT_SECONDS),
            Instruction::WaitUntilCondition => out.push(opcodes::WAIT_UNTIL),
        }
    }

    /// Number of bytes this instruction occupies in the code section.
    pub fn encoded_len(&self) -> usize {
        match self {
            Instruction::PushInt(_) => 9,
            Instruction::PushFloat(_) => 5,
            Instruction::PushString(_)
            | Instruction::LoadGlobal(_)
            | Instruction::StoreGlobal(_) => 3,
            Instruction::LoadLocal(_) | Instruction::StoreLocal(_) => 2,
            Instruction::Jump(_) | Instruction::JumpIfFalse(_) => 5,
            Instruction::Call { .. } => 6,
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
                opcodes::CALL => {
                    let target =
                        u32::from_le_bytes(read_operand::<4>(code, &mut cursor, pc, opcode)?);
                    let argc = read_operand::<1>(code, &mut cursor, pc, opcode)?[0];
                    Instruction::Call { target, argc }
                }
                opcodes::CALL_NATIVE => {
                    let index =
                        u16::from_le_bytes(read_operand::<2>(code, &mut cursor, pc, opcode)?);
                    let argc = read_operand::<1>(code, &mut cursor, pc, opcode)?[0];
                    Instruction::CallNative { index, argc }
                }
                opcodes::RETURN => Instruction::Return,
                opcodes::WAIT => Instruction::Wait,
                opcodes::RET => Instruction::Ret,
                opcodes::WAIT_SECONDS => Instruction::WaitSeconds,
                opcodes::WAIT_UNTIL => Instruction::WaitUntilCondition,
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

/// One active user-defined call frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptFrame {
    /// Program counter to resume at when the frame returns.
    pub return_pc: usize,
    /// First local slot owned by the frame.
    pub local_base: usize,
    /// Number of local slots owned by the frame.
    pub local_count: usize,
}

/// Serializable description of a pending wait instruction.
///
/// Only real waits are restorable: `Frames` must be at least 1 and `Seconds`
/// must be finite and positive. `Until` may name any key; an unknown key waits
/// indefinitely by design (VM2-10).
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptWaitSnapshot {
    /// Wait for a number of frames.
    Frames(u32),
    /// Wait for a number of seconds.
    Seconds(f32),
    /// Wait until the named engine global becomes non-zero.
    Until(String),
}

/// Plain-data snapshot of a VM thread, suitable for save systems.
///
/// It captures the program counter, operand stack, local and global frames,
/// call frames, lifecycle status, executed-instruction counter, last error and
/// any pending wait. The program and native registry are not included: restore
/// the snapshot into a VM built from the same program.
///
/// Restore checks the SHA-256 of the serialized program, including its
/// version, string table and native declarations. Hosts must still provide
/// compatible native implementations. This identity check does not
/// authenticate save data.
///
/// A snapshot is a checkpoint, not a transaction log: external effects of
/// natives and [`ScriptContext`] mutations (globals, events) are not captured.
/// Restoring and re-running replays that segment, so natives between a
/// checkpoint and its restore must be idempotent or checkpointed by the host.
///
/// Equality is by value: float payloads compare with `==`, so a stack holding
/// `Float(NaN)` does not compare equal to an otherwise identical snapshot even
/// though restoring it reproduces the same bits.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptVmSnapshot {
    /// SHA-256 of [`ScriptProgram::to_bytes`] for the originating VM.
    pub program_fingerprint: [u8; 32],
    pub pc: usize,
    pub stack: Vec<ScriptValue>,
    pub locals: Vec<ScriptValue>,
    pub globals: Vec<ScriptValue>,
    pub status: VmStatus,
    pub frames: Vec<ScriptFrame>,
    pub instructions_executed: u64,
    pub last_error: Option<ScriptError>,
    pub wait: Option<ScriptWaitSnapshot>,
}

/// Pending wait request produced by a wait instruction.
enum VmWait {
    Frames(u32),
    Seconds(f32),
    Until {
        key: String,
        predicate: Box<dyn Fn(&ScriptContext) -> bool + Send + Sync>,
    },
}

impl VmWait {
    fn until(key: String) -> Self {
        let predicate_key = key.clone();
        VmWait::Until {
            key,
            predicate: Box::new(move |context: &ScriptContext| {
                context.get_global(&predicate_key) != 0
            }),
        }
    }

    fn into_yield(self) -> ScriptYield {
        match self {
            VmWait::Frames(frames) => ScriptYield::WaitFrames(frames),
            VmWait::Seconds(seconds) => ScriptYield::WaitSeconds(seconds),
            VmWait::Until { predicate, .. } => ScriptYield::WaitUntil(predicate),
        }
    }

    fn to_snapshot(&self) -> ScriptWaitSnapshot {
        match self {
            VmWait::Frames(frames) => ScriptWaitSnapshot::Frames(*frames),
            VmWait::Seconds(seconds) => ScriptWaitSnapshot::Seconds(*seconds),
            VmWait::Until { key, .. } => ScriptWaitSnapshot::Until(key.clone()),
        }
    }
}

impl std::fmt::Debug for VmWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmWait::Frames(frames) => write!(f, "Frames({frames})"),
            VmWait::Seconds(seconds) => write!(f, "Seconds({seconds})"),
            VmWait::Until { key, .. } => write!(f, "Until({key:?})"),
        }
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
    program_fingerprint: std::sync::OnceLock<[u8; 32]>,
    registry: NativeRegistry,
    pc: usize,
    stack: Vec<ScriptValue>,
    locals: Vec<ScriptValue>,
    globals: Vec<ScriptValue>,
    frames: Vec<ScriptFrame>,
    status: VmStatus,
    last_error: Option<ScriptError>,
    /// Wait produced by the last wait instruction but not yet resumed past.
    /// It is the source of truth for snapshots: `tick` can hand a clone of it
    /// to the fiber without losing the VM's record of the pending wait.
    active_wait: Option<ScriptWaitSnapshot>,
    /// Wait handed to the caller by `execute` for this run only.
    pending_wait: Option<VmWait>,
    /// Instruction-boundary bitmap used to validate jumps and calls.
    boundaries: Vec<bool>,
    max_stack: usize,
    max_call_depth: usize,
    instruction_budget: u32,
    instructions_executed: u64,
}

impl ScriptVm {
    /// Creates a VM for `program`, resolving natives against `registry` at call time.
    pub fn new(program: ScriptProgram, registry: NativeRegistry) -> Self {
        let boundaries = instruction_boundaries(&program.code);
        let locals = vec![ScriptValue::Int(0); program.locals as usize];
        let globals = vec![ScriptValue::Int(0); program.globals as usize];
        Self {
            program,
            program_fingerprint: std::sync::OnceLock::new(),
            registry,
            pc: 0,
            stack: Vec::new(),
            locals,
            globals,
            frames: Vec::new(),
            status: VmStatus::Ready,
            last_error: None,
            active_wait: None,
            pending_wait: None,
            boundaries,
            max_stack: DEFAULT_STACK_LIMIT,
            max_call_depth: DEFAULT_CALL_DEPTH,
            instruction_budget: DEFAULT_INSTRUCTION_BUDGET,
            instructions_executed: 0,
        }
    }

    /// Overrides the operand stack limit.
    pub fn with_max_stack(mut self, max_stack: usize) -> Self {
        self.max_stack = max_stack.max(1);
        self
    }

    /// Overrides the maximum nested user-defined call depth.
    pub fn with_max_call_depth(mut self, max_call_depth: usize) -> Self {
        self.max_call_depth = max_call_depth.max(1);
        self
    }

    /// Overrides the per-tick instruction budget.
    pub fn with_instruction_budget(mut self, budget: u32) -> Self {
        self.instruction_budget = budget.max(1);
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

    /// Active call frames, outermost first.
    pub fn frames(&self) -> &[ScriptFrame] {
        &self.frames
    }

    /// Error raised by the most recent run, if any.
    pub fn last_error(&self) -> Option<&ScriptError> {
        self.last_error.as_ref()
    }

    /// Total number of instructions executed over the VM's lifetime.
    ///
    /// A decode failure (invalid opcode, truncated instruction) is not counted:
    /// the counter increments only for instructions that decoded and were
    /// attempted, including ones that then faulted (VM2-11). The counter
    /// saturates instead of wrapping.
    pub fn instructions_executed(&self) -> u64 {
        self.instructions_executed
    }

    /// Runs until `wait`, `return` or the configured instruction budget is exhausted.
    pub fn run(&mut self, context: &mut ScriptContext) -> Result<VmStatus, ScriptError> {
        let budget = self.instruction_budget;
        self.run_with_budget(context, budget)
    }

    /// Runs with an explicit instruction budget for this call.
    ///
    /// Budget exhaustion is resumable: `pc` is left at the instruction that
    /// would have run next and the stack is untouched, so a later call continues
    /// exactly where this one stopped. Every other error is a terminal fault:
    /// the VM becomes [`VmStatus::Finished`], `last_error` records the fault and
    /// later calls execute nothing. A faulting instruction may have been
    /// partially applied (for example a native callback that already wrote a
    /// global); post-fault state is for diagnostics only.
    pub fn run_with_budget(
        &mut self,
        context: &mut ScriptContext,
        budget: u32,
    ) -> Result<VmStatus, ScriptError> {
        if self.status != VmStatus::Finished {
            if budget == 0 {
                // A zero budget is a pure no-op: it must not clear a pending
                // wait, flip a waiting VM to running or reset `last_error`
                // (VM2-04).
                return Err(ScriptError::BudgetExhausted { limit: budget });
            }
            self.last_error = None;
        }
        let result = self.execute(context, budget);
        if let Err(error) = &result {
            self.last_error = Some(error.clone());
            if !matches!(error, ScriptError::BudgetExhausted { .. }) {
                self.status = VmStatus::Finished;
            }
        }
        result
    }

    /// Advances the VM by one fiber tick and maps its state onto the fiber protocol.
    ///
    /// Waits yield their matching [`ScriptYield`]. Budget exhaustion yields
    /// [`ScriptYield::Yield`] so the thread is suspended and resumes on a later
    /// tick instead of being killed. Faults yield [`ScriptYield::Done`].
    ///
    /// The VM keeps its own record of a wait it produced, so calling `tick`
    /// again without going through a fiber re-checks the wait instead of
    /// resuming past it; [`ScriptVm::snapshot`] keeps reporting it until
    /// execution actually resumes.
    ///
    /// A wait armed by this call is reported before it is evaluated, so a
    /// condition that is already true still costs one further `tick` before
    /// the fiber resumes. That latency is the documented yield contract, not a
    /// missed wake-up: keeping it means a script's frame count does not depend
    /// on when a host happened to set the global it waits on (VM2-10).
    pub fn tick(&mut self, ctx: &mut ScriptContext) -> ScriptYield {
        if self.status == VmStatus::Finished {
            self.pending_wait = None;
            self.active_wait = None;
            return ScriptYield::Done;
        }
        if let Some(wait) = self.pending_wait.take() {
            self.active_wait = Some(wait.to_snapshot());
            return wait.into_yield();
        }
        if let Some(wait) = self.active_wait.clone() {
            match wait {
                ScriptWaitSnapshot::Frames(frames) => {
                    if frames > 1 {
                        let remaining = frames - 1;
                        self.active_wait = Some(ScriptWaitSnapshot::Frames(remaining));
                        return ScriptYield::WaitFrames(remaining);
                    }
                }
                ScriptWaitSnapshot::Seconds(seconds) => {
                    let remaining = seconds - sanitize_seconds(ctx.delta_time);
                    if remaining > 0.0 {
                        self.active_wait = Some(ScriptWaitSnapshot::Seconds(remaining));
                        return ScriptYield::WaitSeconds(remaining);
                    }
                }
                ScriptWaitSnapshot::Until(key) => {
                    if ctx.get_global(&key) == 0 {
                        let predicate_key = key.clone();
                        self.active_wait = Some(ScriptWaitSnapshot::Until(key));
                        return ScriptYield::WaitUntil(Box::new(move |ctx: &ScriptContext| {
                            ctx.get_global(&predicate_key) != 0
                        }));
                    }
                }
            }
            // The wait elapsed; fall through and resume execution.
            self.active_wait = None;
        }
        match self.run(ctx) {
            Ok(VmStatus::Waiting) => match self.pending_wait.take() {
                Some(wait) => {
                    self.active_wait = Some(wait.to_snapshot());
                    wait.into_yield()
                }
                None => ScriptYield::WaitFrames(1),
            },
            Ok(VmStatus::Finished) => ScriptYield::Done,
            Ok(VmStatus::Ready | VmStatus::Running) => ScriptYield::Yield,
            Err(ScriptError::BudgetExhausted { .. }) => ScriptYield::Yield,
            Err(_) => ScriptYield::Done,
        }
    }

    /// Records the live remaining wait so snapshots can report it exactly.
    fn set_active_wait(&mut self, wait: ScriptWaitSnapshot) {
        self.active_wait = Some(wait);
    }

    /// Clears the retained wait once the fiber is ready to resume execution.
    fn clear_active_wait(&mut self) {
        self.active_wait = None;
    }

    /// Re-checks a retained wait before execution resumes.
    ///
    /// Returns `Some(VmStatus::Waiting)` while the wait is still pending, so
    /// the caller must not execute. Returns `None` when no wait is retained or
    /// it has just elapsed. A wait handed over by the previous `execute` is
    /// taken into `active_wait` and checked in the same call, so entering
    /// through `run` does not change the wait length by a frame.
    fn poll_retained_wait(&mut self, context: &ScriptContext) -> Option<VmStatus> {
        if let Some(wait) = self.pending_wait.take() {
            self.active_wait = Some(wait.to_snapshot());
        }
        let wait = self.active_wait.clone()?;
        let still_waiting = match wait {
            ScriptWaitSnapshot::Frames(frames) => {
                if frames > 1 {
                    self.active_wait = Some(ScriptWaitSnapshot::Frames(frames - 1));
                    true
                } else {
                    false
                }
            }
            ScriptWaitSnapshot::Seconds(seconds) => {
                let remaining = seconds - sanitize_seconds(context.delta_time);
                if remaining > 0.0 {
                    self.active_wait = Some(ScriptWaitSnapshot::Seconds(remaining));
                    true
                } else {
                    false
                }
            }
            ScriptWaitSnapshot::Until(key) => {
                if context.get_global(&key) == 0 {
                    self.active_wait = Some(ScriptWaitSnapshot::Until(key));
                    true
                } else {
                    false
                }
            }
        };
        if still_waiting {
            Some(VmStatus::Waiting)
        } else {
            self.active_wait = None;
            None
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
        if budget == 0 {
            // A zero budget is a pure no-op: it must not clear a pending wait or
            // flip a waiting VM back to running (VM2-04).
            return Err(ScriptError::BudgetExhausted { limit: budget });
        }
        // Honour a retained wait exactly like `tick`: re-check it, decrement it
        // once, or return it. Clearing it unconditionally here would let a
        // nonzero `run` resume past a wait that never elapsed (VM-W2).
        if let Some(status) = self.poll_retained_wait(context) {
            self.status = VmStatus::Waiting;
            return Ok(status);
        }
        self.status = VmStatus::Running;
        let mut executed: u32 = 0;

        loop {
            if executed >= budget {
                // `pc` already points at the next instruction, so the caller can
                // resume without losing or repeating work.
                return Err(ScriptError::BudgetExhausted { limit: budget });
            }

            let (instruction, next_pc) = Instruction::decode(&self.program.code, self.pc)?;
            executed += 1;
            self.instructions_executed = self.instructions_executed.saturating_add(1);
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
                    let slot = self.local_slot(index)?;
                    let value = self
                        .locals
                        .get(slot)
                        .cloned()
                        .ok_or(ScriptError::BadLocalIndex(index as usize))?;
                    self.push(value)?;
                }
                Instruction::StoreLocal(index) => {
                    let slot = self.local_slot(index)?;
                    let value = self.pop("store_local")?;
                    if let Some(destination) = self.locals.get_mut(slot) {
                        *destination = value;
                    }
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
                    if index as usize >= self.globals.len() {
                        return Err(ScriptError::BadGlobalIndex(index as usize));
                    }
                    let value = self.pop("store_global")?;
                    self.globals[index as usize] = value;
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
                    // Validate the target even when the jump is not taken so
                    // malformed bytecode fails deterministically (VM2-09).
                    let target = self.jump_target(next_pc, offset);
                    match target {
                        Ok(target) => {
                            if !condition.is_truthy() {
                                self.pc = target;
                            }
                        }
                        Err(error) => {
                            self.stack.push(condition);
                            return Err(error);
                        }
                    }
                }
                Instruction::Call { target, argc } => self.call(target, argc, next_pc)?,
                Instruction::CallNative { index, argc } => {
                    self.call_native(context, index, argc)?
                }
                Instruction::Return => {
                    self.status = VmStatus::Finished;
                    self.active_wait = None;
                    return Ok(VmStatus::Finished);
                }
                Instruction::Wait => {
                    self.active_wait = Some(ScriptWaitSnapshot::Frames(1));
                    self.pending_wait = Some(VmWait::Frames(1));
                    self.status = VmStatus::Waiting;
                    return Ok(VmStatus::Waiting);
                }
                Instruction::Ret => {
                    if let Some(frame) = self.frames.pop() {
                        self.locals.truncate(frame.local_base);
                        self.pc = frame.return_pc;
                    } else {
                        self.status = VmStatus::Finished;
                        self.active_wait = None;
                        return Ok(VmStatus::Finished);
                    }
                }
                Instruction::WaitSeconds => {
                    let value = self.pop("wait_seconds")?;
                    let seconds = match value.as_float() {
                        Some(seconds) => seconds,
                        None => {
                            self.stack.push(value);
                            return Err(ScriptError::TypeMismatch {
                                opcode: "wait_seconds",
                                expected: "number",
                            });
                        }
                    };
                    let seconds = sanitize_seconds(seconds);
                    // A zero duration is not a wait: arming one would leave a
                    // `Waiting` state whose own snapshot is rejected as an
                    // impossible wait, while the next poll resumes anyway. A
                    // negative, NaN or infinite duration sanitizes to zero.
                    if seconds > 0.0 {
                        self.active_wait = Some(ScriptWaitSnapshot::Seconds(seconds));
                        self.pending_wait = Some(VmWait::Seconds(seconds));
                        self.status = VmStatus::Waiting;
                        return Ok(VmStatus::Waiting);
                    }
                }
                Instruction::WaitUntilCondition => {
                    let value = self.pop("wait_until")?;
                    let key = match value.as_str() {
                        Some(key) => key.to_string(),
                        None => {
                            self.stack.push(value);
                            return Err(ScriptError::TypeMismatch {
                                opcode: "wait_until",
                                expected: "string",
                            });
                        }
                    };
                    self.active_wait = Some(ScriptWaitSnapshot::Until(key.clone()));
                    self.pending_wait = Some(VmWait::until(key));
                    self.status = VmStatus::Waiting;
                    return Ok(VmStatus::Waiting);
                }
            }
        }
    }

    fn local_slot(&self, index: u8) -> Result<usize, ScriptError> {
        let (base, len) = match self.frames.last() {
            Some(frame) => (frame.local_base, frame.local_count),
            None => (0, self.program.locals as usize),
        };
        let offset = index as usize;
        if offset >= len {
            return Err(ScriptError::BadLocalIndex(offset));
        }
        Ok(base + offset)
    }

    fn call(&mut self, target: u32, argc: u8, return_pc: usize) -> Result<(), ScriptError> {
        let address = target as usize;
        if address >= self.program.code.len()
            || !self.boundaries.get(address).copied().unwrap_or(false)
        {
            return Err(ScriptError::InvalidCallTarget(target));
        }
        if self.frames.len() >= self.max_call_depth {
            return Err(ScriptError::CallDepthExceeded {
                limit: self.max_call_depth,
            });
        }
        // The declared local count is a hard per-frame bound: `argc` fills the
        // callee's first slots but may not expand the frame past it (VM2-05).
        if argc as usize > self.program.locals as usize {
            return Err(ScriptError::TooManyArguments {
                argc: argc as usize,
                locals: self.program.locals as usize,
            });
        }
        if self.stack.len() < argc as usize {
            return Err(ScriptError::StackUnderflow {
                opcode: "call",
                needed: argc as usize,
                available: self.stack.len(),
            });
        }

        let args = self.stack.split_off(self.stack.len() - argc as usize);
        let local_base = self.locals.len();
        let local_count = self.program.locals as usize;
        self.locals.extend(args);
        self.locals
            .resize(local_base + local_count, ScriptValue::Int(0));
        self.frames.push(ScriptFrame {
            return_pc,
            local_base,
            local_count,
        });
        self.pc = address;
        Ok(())
    }

    fn jump_target(&self, base: usize, offset: i32) -> Result<usize, ScriptError> {
        let target = base as i64 + i64::from(offset);
        if target < 0 {
            return Err(ScriptError::InvalidJump(offset));
        }
        let target = usize::try_from(target).map_err(|_| ScriptError::InvalidJump(offset))?;
        // Only instruction boundaries are valid targets. `boundaries` also holds
        // `code.len()`, so jumping to the end behaves exactly like falling off
        // the end (`EndOfCode` on the next decode).
        if target > self.program.code.len()
            || !self.boundaries.get(target).copied().unwrap_or(false)
        {
            return Err(ScriptError::InvalidJump(offset));
        }
        Ok(target)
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
        match eval_arithmetic(op, &left, &right) {
            Ok(result) => self.push(result),
            Err(error) => {
                // Restore the operands so the faulted VM's stack stays inspectable.
                self.stack.push(left);
                self.stack.push(right);
                Err(error)
            }
        }
    }

    fn compare(&mut self, op: CompareOp) -> Result<(), ScriptError> {
        let (left, right) = self.pop_two(op.name())?;
        match eval_compare(op, &left, &right) {
            Ok(result) => self.push(ScriptValue::Int(if result { 1 } else { 0 })),
            Err(error) => {
                self.stack.push(left);
                self.stack.push(right);
                Err(error)
            }
        }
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
        // Reserve the return slot before running the callback: a native that
        // succeeded must not turn into a fault after its side effects, losing
        // its return value (VM2-06). This can reject a non-returning native
        // when the stack is already full; failing before effects is preferable.
        if self.stack.len() >= self.max_stack {
            self.stack.extend(args);
            return Err(ScriptError::StackOverflow {
                limit: self.max_stack,
            });
        }
        let (outcome, return_value) = {
            let mut native_context = NativeContext {
                args: &args,
                globals: &mut self.globals,
                context,
                return_value: None,
            };
            let outcome = callback(&mut native_context);
            (outcome, native_context.take_return())
        };
        match outcome {
            Ok(()) => match return_value {
                Some(value) => self.push(value),
                None => Ok(()),
            },
            Err(error) => {
                // Give the arguments back so the fault leaves the stack inspectable.
                self.stack.extend(args);
                Err(error)
            }
        }
    }

    fn program_fingerprint(&self) -> [u8; 32] {
        // A VM's program is immutable. Pay the hashing cost once and only
        // when the host actually requests a checkpoint or restore.
        *self.program_fingerprint.get_or_init(|| {
            use sha2::{Digest, Sha256};
            let mut digest = Sha256::new();
            self.program.encode_into(|bytes| digest.update(bytes));
            digest.finalize().into()
        })
    }

    /// Captures the resumable state of this thread as plain data.
    ///
    /// The reported wait is the VM's retained wait record, kept up to date by
    /// the owning [`ScriptFiber`] while it waits, so it survives a wait being
    /// handed to the fiber (VM2-01).
    pub fn snapshot(&self) -> ScriptVmSnapshot {
        ScriptVmSnapshot {
            program_fingerprint: self.program_fingerprint(),
            pc: self.pc,
            stack: self.stack.clone(),
            locals: self.locals.clone(),
            globals: self.globals.clone(),
            status: self.status,
            frames: self.frames.clone(),
            instructions_executed: self.instructions_executed,
            last_error: self.last_error.clone(),
            wait: self
                .active_wait
                .clone()
                .or_else(|| self.pending_wait.as_ref().map(VmWait::to_snapshot)),
        }
    }

    /// Restores a snapshot produced by [`ScriptVm::snapshot`].
    ///
    /// Fails with [`ScriptError::InvalidSnapshot`] when the snapshot does not
    /// fit this VM's program or configured stack limit, points into the middle
    /// of an instruction, carries impossible frame data, wait values or an
    /// inconsistent status/wait/error combination. A failed restore leaves the
    /// VM unchanged.
    ///
    /// When this VM is owned by a [`ScriptFiber`], prefer
    /// [`ScriptFiber::restore_vm_snapshot`] (or
    /// [`ScriptManager::restore_vm_snapshot`]) so the fiber's wait state is
    /// resynchronized. A bare restore is still wait-safe: the fiber adopts the
    /// VM's retained wait at the start of its next tick (VM-W1).
    pub fn restore_snapshot(&mut self, snapshot: &ScriptVmSnapshot) -> Result<(), ScriptError> {
        self.validate_snapshot(snapshot)?;

        self.pc = snapshot.pc;
        self.stack = snapshot.stack.clone();
        self.locals = snapshot.locals.clone();
        self.globals = snapshot.globals.clone();
        self.frames = snapshot.frames.clone();
        self.status = snapshot.status;
        self.instructions_executed = snapshot.instructions_executed;
        self.last_error = snapshot.last_error.clone();
        self.active_wait = snapshot.wait.clone();
        self.pending_wait = None;
        Ok(())
    }

    /// Checks that a snapshot can be applied to this VM without corrupting it.
    fn validate_snapshot(&self, snapshot: &ScriptVmSnapshot) -> Result<(), ScriptError> {
        if snapshot.program_fingerprint != self.program_fingerprint() {
            return Err(ScriptError::InvalidSnapshot("program fingerprint mismatch".into()));
        }
        let code_len = self.program.code.len();
        if snapshot.pc > code_len {
            return Err(ScriptError::InvalidSnapshot(format!(
                "pc {} is outside the {code_len} byte code section",
                snapshot.pc
            )));
        }
        if snapshot.pc < code_len && !self.boundaries.get(snapshot.pc).copied().unwrap_or(false) {
            return Err(ScriptError::InvalidSnapshot(format!(
                "pc {} is not an instruction boundary",
                snapshot.pc
            )));
        }
        if snapshot.globals.len() != self.program.globals as usize {
            return Err(ScriptError::InvalidSnapshot(format!(
                "expected {} global slot(s), snapshot has {}",
                self.program.globals,
                snapshot.globals.len()
            )));
        }
        if snapshot.stack.len() > self.max_stack {
            return Err(ScriptError::InvalidSnapshot(format!(
                "stack of {} value(s) exceeds the limit of {}",
                snapshot.stack.len(),
                self.max_stack
            )));
        }
        // A saturated counter is a live state: `execute` increments it with
        // `saturating_add`, so a snapshot taken at `u64::MAX` must restore and
        // keep saturating rather than being rejected (VM-W3).
        if snapshot.frames.len() > self.max_call_depth {
            return Err(ScriptError::InvalidSnapshot(format!(
                "{} frame(s) exceed the call depth limit of {}",
                snapshot.frames.len(),
                self.max_call_depth
            )));
        }

        let mut expected_base = self.program.locals as usize;
        for frame in &snapshot.frames {
            if frame.local_base != expected_base {
                return Err(ScriptError::InvalidSnapshot(format!(
                    "frame base {} does not follow the previous frame end {expected_base}",
                    frame.local_base
                )));
            }
            // Frames now have exactly `program.locals` slots (`argc` may not
            // expand them, VM2-05); the wider upper bound keeps snapshots from
            // the earlier expanding semantics restorable.
            let max_frame_locals = expected_max_frame_locals(self.program.locals);
            if frame.local_count < self.program.locals as usize
                || frame.local_count > max_frame_locals
            {
                return Err(ScriptError::InvalidSnapshot(format!(
                    "frame local count {} is outside {}..={max_frame_locals}",
                    frame.local_count, self.program.locals
                )));
            }
            let end = frame
                .local_base
                .checked_add(frame.local_count)
                .ok_or_else(|| {
                    ScriptError::InvalidSnapshot("frame window overflows usize".to_string())
                })?;
            if end > snapshot.locals.len() {
                return Err(ScriptError::InvalidSnapshot(format!(
                    "frame window {}..{} exceeds {} local slot(s)",
                    frame.local_base,
                    end,
                    snapshot.locals.len()
                )));
            }
            if frame.return_pc > code_len {
                return Err(ScriptError::InvalidSnapshot(format!(
                    "frame return pc {} is outside the code section",
                    frame.return_pc
                )));
            }
            if frame.return_pc < code_len
                && !self
                    .boundaries
                    .get(frame.return_pc)
                    .copied()
                    .unwrap_or(false)
            {
                return Err(ScriptError::InvalidSnapshot(format!(
                    "frame return pc {} is not an instruction boundary",
                    frame.return_pc
                )));
            }
            expected_base = end;
        }
        if snapshot.locals.len() != expected_base {
            return Err(ScriptError::InvalidSnapshot(format!(
                "expected {expected_base} local slot(s), snapshot has {}",
                snapshot.locals.len()
            )));
        }

        // A wait must be a real wait: `Frames(0)` is nonsense and a non-finite
        // or non-positive duration is not a duration (`+inf` never elapses in
        // `poll_retained_wait`; the others are already over). VM-W3.
        match &snapshot.wait {
            Some(ScriptWaitSnapshot::Frames(0)) => {
                return Err(ScriptError::InvalidSnapshot(
                    "wait of zero frames is not a wait".to_string(),
                ));
            }
            Some(ScriptWaitSnapshot::Seconds(seconds))
                if !seconds.is_finite() || *seconds <= 0.0 =>
            {
                return Err(ScriptError::InvalidSnapshot(format!(
                    "wait of {seconds} second(s) is not a finite positive duration"
                )));
            }
            _ => {}
        }

        // Status/wait/error consistency. `BudgetExhausted` is the only
        // resumable error and is what a live budget pause (including a
        // zero-budget no-op) leaves behind; every other error is terminal.
        // Only a waiting VM may carry a wait, and a waiting VM has no error.
        match snapshot.status {
            VmStatus::Waiting => {
                if snapshot.wait.is_none() {
                    return Err(ScriptError::InvalidSnapshot(
                        "waiting snapshot has no pending wait".to_string(),
                    ));
                }
                if snapshot.last_error.is_some() {
                    return Err(ScriptError::InvalidSnapshot(
                        "waiting snapshot carries an error".to_string(),
                    ));
                }
            }
            VmStatus::Finished | VmStatus::Ready | VmStatus::Running => {
                if snapshot.wait.is_some() {
                    return Err(ScriptError::InvalidSnapshot(format!(
                        "{:?} snapshot carries a pending wait",
                        snapshot.status
                    )));
                }
            }
        }
        match snapshot.status {
            VmStatus::Ready => {
                if snapshot.last_error.is_some() {
                    return Err(ScriptError::InvalidSnapshot(
                        "ready snapshot carries an error".to_string(),
                    ));
                }
                // A ready VM has not run yet.
                if snapshot.instructions_executed != 0 {
                    return Err(ScriptError::InvalidSnapshot(
                        "ready snapshot has executed instructions".to_string(),
                    ));
                }
            }
            VmStatus::Running => {
                if let Some(error) = &snapshot.last_error {
                    if !matches!(error, ScriptError::BudgetExhausted { .. }) {
                        return Err(ScriptError::InvalidSnapshot(
                            "running snapshot carries a terminal error".to_string(),
                        ));
                    }
                }
            }
            VmStatus::Waiting | VmStatus::Finished => {}
        }
        Ok(())
    }

    /// Builds a VM from `program` and immediately restores `snapshot`.
    pub fn from_snapshot(
        program: ScriptProgram,
        registry: NativeRegistry,
        snapshot: &ScriptVmSnapshot,
    ) -> Result<Self, ScriptError> {
        let mut vm = Self::new(program, registry);
        vm.restore_snapshot(snapshot)?;
        Ok(vm)
    }
}

/// Computes which code offsets are instruction boundaries.
///
/// Decoding stops at the first invalid instruction; offsets past that point are
/// not considered boundaries. The end of the code section is always a boundary
/// so jumps to the end are handled consistently with fall-through.
///
/// This implicitly requires dense sequential code without padding or embedded
/// data: bytes after an invalid opcode are unreachable by jumps even if they
/// would decode (VM2-09).
fn instruction_boundaries(code: &[u8]) -> Vec<bool> {
    let mut boundaries = vec![false; code.len() + 1];
    if let Some(end) = boundaries.last_mut() {
        *end = true;
    }
    let mut pc = 0;
    while pc < code.len() {
        boundaries[pc] = true;
        match Instruction::decode(code, pc) {
            Ok((_, next)) => pc = next,
            Err(_) => break,
        }
    }
    boundaries
}

/// Total order between an integer and a float, exactly.
///
/// Returns `None` when `float` is NaN (unordered, like IEEE comparisons).
/// The integer is never converted to `f64` for the decision: beyond 2^53 that
/// conversion rounds and would report distinct values as equal.
fn cmp_int_float(int: i64, float: f32) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;

    if float.is_nan() {
        return None;
    }
    if float == f32::INFINITY {
        return Some(Ordering::Less);
    }
    if float == f32::NEG_INFINITY {
        return Some(Ordering::Greater);
    }
    // Every finite f32 is integral in i128, so this truncation is exact.
    let truncated = float as i128;
    let int = i128::from(int);
    Some(match int.cmp(&truncated) {
        Ordering::Equal => {
            // Same integer part: a fractional float compares greater than it
            // (for positive floats) and less than it (for negative floats).
            let fractional = float.fract();
            if fractional > 0.0 {
                Ordering::Less
            } else if fractional < 0.0 {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
        other => other,
    })
}

/// Largest local count a live frame can have: declared locals or `argc <= 255`.
fn expected_max_frame_locals(program_locals: u16) -> usize {
    (program_locals as usize).max(u8::MAX as usize)
}

fn eval_arithmetic(
    op: ArithOp,
    left: &ScriptValue,
    right: &ScriptValue,
) -> Result<ScriptValue, ScriptError> {
    match (left, right) {
        (ScriptValue::Int(a), ScriptValue::Int(b)) => {
            let (a, b) = (*a, *b);
            Ok(ScriptValue::Int(match op {
                ArithOp::Add => a.wrapping_add(b),
                ArithOp::Sub => a.wrapping_sub(b),
                ArithOp::Mul => a.wrapping_mul(b),
                ArithOp::Div => {
                    if b == 0 {
                        return Err(ScriptError::DivisionByZero);
                    }
                    a.wrapping_div(b)
                }
            }))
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
            Ok(ScriptValue::Float(match op {
                ArithOp::Add => a + b,
                ArithOp::Sub => a - b,
                ArithOp::Mul => a * b,
                ArithOp::Div => {
                    if b == 0.0 {
                        return Err(ScriptError::DivisionByZero);
                    }
                    a / b
                }
            }))
        }
    }
}

fn eval_compare(
    op: CompareOp,
    left: &ScriptValue,
    right: &ScriptValue,
) -> Result<bool, ScriptError> {
    use std::cmp::Ordering;

    let ordering = match (left, right) {
        (ScriptValue::Int(a), ScriptValue::Int(b)) => Some(a.cmp(b)),
        (ScriptValue::Float(a), ScriptValue::Float(b)) => a.partial_cmp(b),
        // Mixed comparisons are exact: converting the integer to f64 would
        // silently round values beyond 2^53 (VM2-03).
        (ScriptValue::Int(a), ScriptValue::Float(b)) => cmp_int_float(*a, *b),
        (ScriptValue::Float(a), ScriptValue::Int(b)) => {
            cmp_int_float(*b, *a).map(std::cmp::Ordering::reverse)
        }
        (ScriptValue::Str(a), ScriptValue::Str(b)) => Some(a.cmp(b)),
        _ => {
            return Err(ScriptError::TypeMismatch {
                opcode: op.name(),
                expected: "comparable values",
            })
        }
    };
    Ok(match op {
        CompareOp::Eq => ordering == Some(Ordering::Equal),
        CompareOp::Ne => ordering != Some(Ordering::Equal),
        CompareOp::Lt => ordering == Some(Ordering::Less),
        CompareOp::Le => matches!(ordering, Some(Ordering::Less | Ordering::Equal)),
        CompareOp::Gt => ordering == Some(Ordering::Greater),
        CompareOp::Ge => matches!(ordering, Some(Ordering::Greater | Ordering::Equal)),
    })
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
    fn update_reports_a_faulted_vm_fibers_error_to_the_caller() {
        let mut clean = ScriptProgramBuilder::new();
        clean
            .emit(Instruction::PushInt(1))
            .emit(Instruction::Return);
        let mut faulting = ScriptProgramBuilder::new();
        emit(
            &mut faulting,
            &[
                Instruction::PushInt(1),
                Instruction::PushInt(0),
                Instruction::Div,
                Instruction::Return,
            ],
        );

        let mut manager = ScriptManager::new();
        let clean_id =
            manager.spawn_vm("Clean", ScriptVm::new(clean.build(), NativeRegistry::new()));
        let faulting_id = manager.spawn_vm(
            "Faulting",
            ScriptVm::new(faulting.build(), NativeRegistry::new()),
        );

        let finished = manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 0, "both fibers are dropped");
        assert_eq!(finished.len(), 2);
        assert_eq!(finished[0].id, clean_id);
        assert_eq!(finished[0].last_error, None);
        assert_eq!(finished[1].id, faulting_id);
        assert_eq!(finished[1].name, "Faulting");
        assert_eq!(finished[1].last_error, Some(ScriptError::DivisionByZero));

        // Reports are per update: the next tick must not resurrect the old error.
        assert!(manager.update(0.016).is_empty());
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

    #[test]
    fn call_frames_pass_arguments_and_restore_locals() {
        let mut builder = ScriptProgramBuilder::new().locals(2);
        let main_len = Instruction::PushInt(99).encoded_len()
            + Instruction::StoreLocal(0).encoded_len()
            + Instruction::PushInt(2).encoded_len()
            + Instruction::PushInt(3).encoded_len()
            + Instruction::Call { target: 0, argc: 2 }.encoded_len()
            + Instruction::LoadLocal(0).encoded_len()
            + Instruction::Return.encoded_len();
        let function_start = main_len as u32;

        emit(
            &mut builder,
            &[
                Instruction::PushInt(99),
                Instruction::StoreLocal(0),
                Instruction::PushInt(2),
                Instruction::PushInt(3),
                Instruction::Call {
                    target: function_start,
                    argc: 2,
                },
                Instruction::LoadLocal(0),
                Instruction::Return,
                Instruction::LoadLocal(0),
                Instruction::LoadLocal(1),
                Instruction::Add,
                Instruction::StoreLocal(0),
                Instruction::LoadLocal(0),
                Instruction::Ret,
            ],
        );

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        // The callee returns 5 while the caller's local 0 is still 99.
        assert_eq!(vm.stack(), &[ScriptValue::Int(5), ScriptValue::Int(99)]);
        assert!(vm.frames().is_empty());
    }

    #[test]
    fn call_depth_limit_is_enforced() {
        let mut builder = ScriptProgramBuilder::new();
        builder.emit(Instruction::Call { target: 0, argc: 0 });

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new()).with_max_call_depth(4);
        let error = vm.run(&mut ScriptContext::new()).expect_err("call depth");
        assert_eq!(error, ScriptError::CallDepthExceeded { limit: 4 });
        assert_eq!(vm.frames().len(), 4);
        assert_eq!(vm.status(), VmStatus::Finished);
    }

    #[test]
    fn wait_seconds_yields_seconds() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushFloat(2.5),
                Instruction::WaitSeconds,
                Instruction::PushInt(1),
                Instruction::Return,
            ],
        );

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        match vm.tick(&mut context) {
            ScriptYield::WaitSeconds(seconds) => assert!((seconds - 2.5).abs() < f32::EPSILON),
            _ => panic!("expected a WaitSeconds yield"),
        }
        // `run` honours the retained wait: a zero delta keeps waiting instead
        // of resuming past it (VM-W2).
        assert_eq!(vm.run(&mut context).expect("re-check"), VmStatus::Waiting);
        context.delta_time = 2.5;
        assert_eq!(vm.run(&mut context).expect("resume"), VmStatus::Finished);
        assert_eq!(vm.stack(), &[ScriptValue::Int(1)]);
    }

    #[test]
    fn zero_or_unusable_wait_seconds_is_not_an_unrestorable_wait() {
        // A wait of zero - or a negative, NaN or infinite duration, which
        // `sanitize_seconds` clamps to zero - is already over. Arming it left
        // a `Waiting` state whose own snapshot restore rejects as an
        // impossible wait while the next poll resumed anyway.
        for seconds in [0.0f32, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let program = wait_seconds_program(seconds);
            let mut vm = ScriptVm::new(program.clone(), NativeRegistry::new());
            let mut context = ScriptContext::new();
            let status = vm.run(&mut context).expect("zero wait runs");
            assert_ne!(status, VmStatus::Waiting, "{seconds} armed a wait");
            assert_eq!(vm.status(), VmStatus::Finished);
            let snapshot = vm.snapshot();
            assert_eq!(snapshot.wait, None, "{seconds} left a wait behind");
            ScriptVm::from_snapshot(program, NativeRegistry::new(), &snapshot)
                .unwrap_or_else(|error| panic!("{seconds}: own snapshot must restore: {error:?}"));
        }
    }

    #[test]
    fn wait_until_condition_yields_predicate() {
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        match vm.tick(&mut context) {
            ScriptYield::WaitUntil(predicate) => {
                assert!(!predicate(&context));
                context.set_global("FLAG", 1);
                assert!(predicate(&context));
            }
            _ => panic!("expected a WaitUntil yield"),
        }
        assert_eq!(vm.run(&mut context).expect("resume"), VmStatus::Finished);
        assert_eq!(vm.stack(), &[ScriptValue::Int(7)]);
    }

    #[test]
    fn budget_exhaustion_resumes_without_losing_instructions() {
        let mut builder = ScriptProgramBuilder::new();
        let instructions = [
            Instruction::PushInt(1),
            Instruction::PushInt(2),
            Instruction::PushInt(3),
            Instruction::PushInt(4),
            Instruction::PushInt(5),
            Instruction::Return,
        ];
        let expected_pc: usize = instructions[..3].iter().map(Instruction::encoded_len).sum();
        emit(&mut builder, &instructions);

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        let error = vm.run_with_budget(&mut context, 3).expect_err("budget");
        assert_eq!(error, ScriptError::BudgetExhausted { limit: 3 });
        assert_eq!(vm.pc(), expected_pc);
        assert_eq!(
            vm.stack(),
            &[
                ScriptValue::Int(1),
                ScriptValue::Int(2),
                ScriptValue::Int(3)
            ]
        );
        assert_eq!(vm.instructions_executed(), 3);

        // Resuming executes the remaining instructions exactly once.
        assert_eq!(
            vm.run_with_budget(&mut context, 3).expect("resume"),
            VmStatus::Finished
        );
        assert_eq!(
            vm.stack(),
            &[
                ScriptValue::Int(1),
                ScriptValue::Int(2),
                ScriptValue::Int(3),
                ScriptValue::Int(4),
                ScriptValue::Int(5)
            ]
        );
        assert_eq!(vm.instructions_executed(), 6);
        assert_eq!(vm.last_error(), None);
    }

    #[test]
    fn snapshot_binds_code_constants_and_native_declarations_before_restore() {
        use sha2::{Digest, Sha256};

        let mut builder = ScriptProgramBuilder::new().globals(1);
        builder.string("alpha");
        builder.native("tick", 0);
        builder.emit(Instruction::PushInt(7)).emit(Instruction::Return);
        let program = builder.build();
        let bytes = program.to_bytes();
        let vm = ScriptVm::new(program.clone(), NativeRegistry::new());
        let mut saved = vm.snapshot();
        saved.globals[0] = ScriptValue::Int(42);
        let expected: [u8; 32] = Sha256::digest(&bytes).into();
        assert_eq!(saved.program_fingerprint, expected);
        let restored = ScriptVm::from_snapshot(
            ScriptProgram::from_bytes(&bytes).unwrap(),
            NativeRegistry::new(),
            &saved,
        ).unwrap();
        assert_eq!(restored.snapshot(), saved);

        let mut changed_code = program.clone();
        changed_code.code[1] ^= 1;
        let mut changed_string = program.clone();
        changed_string.strings[0] = "bravo".into();
        let mut changed_native = program;
        changed_native.natives[0].arity = 1;
        for other in [changed_code, changed_string, changed_native] {
            assert_eq!(other.to_bytes().len(), bytes.len());
            let mut target = ScriptVm::new(other, NativeRegistry::new());
            let before = target.snapshot();
            assert!(matches!(
                target.restore_snapshot(&saved),
                Err(ScriptError::InvalidSnapshot(reason)) if reason.contains("fingerprint")
            ));
            assert_eq!(target.snapshot(), before);
        }
    }

    #[test]
    fn snapshot_round_trips_vm_state() {
        let mut builder = ScriptProgramBuilder::new().globals(1).locals(1);
        let main_len = Instruction::PushInt(7).encoded_len()
            + Instruction::StoreGlobal(0).encoded_len()
            + Instruction::PushInt(4).encoded_len()
            + Instruction::Call { target: 0, argc: 1 }.encoded_len()
            + Instruction::StoreGlobal(0).encoded_len()
            + Instruction::Return.encoded_len();
        let function_start = main_len as u32;

        emit(
            &mut builder,
            &[
                Instruction::PushInt(7),
                Instruction::StoreGlobal(0),
                Instruction::PushInt(4),
                Instruction::Call {
                    target: function_start,
                    argc: 1,
                },
                Instruction::StoreGlobal(0),
                Instruction::Return,
                Instruction::LoadLocal(0),
                Instruction::PushInt(6),
                Instruction::Add,
                Instruction::StoreLocal(0),
                Instruction::PushInt(100),
                Instruction::PushFloat(2.5),
                Instruction::WaitSeconds,
                Instruction::LoadLocal(0),
                Instruction::Ret,
            ],
        );

        let program = builder.build();
        let mut vm = ScriptVm::new(program.clone(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        assert_eq!(
            vm.run(&mut context).expect("run to wait"),
            VmStatus::Waiting
        );

        let snapshot = vm.snapshot();
        assert_eq!(snapshot.frames.len(), 1);
        assert_eq!(snapshot.status, VmStatus::Waiting);
        assert_eq!(snapshot.wait, Some(ScriptWaitSnapshot::Seconds(2.5)));

        let mut restored =
            ScriptVm::from_snapshot(program, NativeRegistry::new(), &snapshot).expect("restore");
        assert_eq!(restored.snapshot(), snapshot);
        // The retained wait is honoured by `run`, so the delta must cover it.
        context.delta_time = 2.5;
        assert_eq!(
            restored.run(&mut context).expect("resume"),
            VmStatus::Finished
        );
        assert_eq!(restored.stack(), &[ScriptValue::Int(100)]);
        assert_eq!(restored.globals(), &[ScriptValue::Int(10)]);
    }

    #[test]
    fn encoded_len_matches_encoding_for_every_instruction() {
        let instructions = [
            Instruction::PushInt(1),
            Instruction::PushFloat(1.5),
            Instruction::PushString(0),
            Instruction::LoadLocal(0),
            Instruction::StoreLocal(0),
            Instruction::LoadGlobal(0),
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
            Instruction::Jump(0),
            Instruction::JumpIfFalse(0),
            Instruction::Call { target: 0, argc: 0 },
            Instruction::CallNative { index: 0, argc: 0 },
            Instruction::Return,
            Instruction::Wait,
            Instruction::Ret,
            Instruction::WaitSeconds,
            Instruction::WaitUntilCondition,
        ];

        for instruction in instructions {
            let mut encoded = Vec::new();
            instruction.encode(&mut encoded);
            assert_eq!(
                instruction.encoded_len(),
                encoded.len(),
                "encoded length mismatch for {instruction:?}"
            );
            let (decoded, next) = Instruction::decode(&encoded, 0).expect("decode");
            assert_eq!(decoded, instruction);
            assert_eq!(next, encoded.len());
        }
    }

    #[test]
    fn jump_into_instruction_interior_is_rejected() {
        let mut builder = ScriptProgramBuilder::new();
        builder.emit(Instruction::Jump(1));
        builder.emit(Instruction::PushInt(0x60));
        builder.emit(Instruction::Return);

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let error = vm
            .run(&mut ScriptContext::new())
            .expect_err("interior jump");
        assert_eq!(error, ScriptError::InvalidJump(1));
    }

    #[test]
    fn jump_to_end_is_consistent_with_fallthrough() {
        let mut builder = ScriptProgramBuilder::new();
        builder.emit(Instruction::Jump(1));
        builder.emit(Instruction::Return);

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let error = vm.run(&mut ScriptContext::new()).expect_err("end of code");
        assert_eq!(error, ScriptError::EndOfCode { pc: 6 });
    }

    #[test]
    fn mixed_int_float_comparison_is_exact() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushInt(16_777_217),
                Instruction::PushFloat(16_777_216.0),
                Instruction::Eq,
                Instruction::PushInt(16_777_217),
                Instruction::PushFloat(16_777_216.0),
                Instruction::Gt,
                Instruction::PushFloat(16_777_216.0),
                Instruction::PushInt(16_777_217),
                Instruction::Lt,
                Instruction::Return,
            ],
        );

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        assert_eq!(
            vm.stack(),
            &[
                ScriptValue::Int(0),
                ScriptValue::Int(1),
                ScriptValue::Int(1)
            ]
        );
    }

    #[test]
    fn non_finite_wait_and_dt_are_sanitized() {
        let mut manager = ScriptManager::new();
        manager.update(f32::NAN);
        assert!(manager.context.total_time.is_finite());
        assert_eq!(manager.context.total_time, 0.0);

        for seconds in [f32::NAN, f32::INFINITY] {
            let mut calls = 0;
            manager.spawn_fiber("NonFiniteWait", move |_ctx: &mut ScriptContext| {
                calls += 1;
                if calls == 1 {
                    ScriptYield::WaitSeconds(seconds)
                } else {
                    ScriptYield::Done
                }
            });
        }

        manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 2);
        manager.update(0.016);
        assert_eq!(manager.active_fiber_count(), 0);
    }

    #[test]
    fn hostile_context_delta_does_not_poison_a_fiber_timer() {
        // `ScriptContext::delta_time` is public. A NaN, infinite or negative
        // delta handed to a directly ticked fiber must not turn its remaining
        // wait into NaN/inf (never elapses, never restores) or grow it.
        let program = wait_seconds_program(30.0);
        for delta in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0] {
            let mut fiber = ScriptFiber::from_vm(
                1,
                "hostile",
                ScriptVm::new(program.clone(), NativeRegistry::new()),
            );
            let mut context = ScriptContext::new();
            fiber.tick(&mut context); // arm the 30 s wait
            context.delta_time = delta;
            fiber.tick(&mut context);
            let snapshot = fiber.vm().expect("vm fiber").snapshot();
            match snapshot.wait {
                Some(ScriptWaitSnapshot::Seconds(remaining)) => {
                    assert!(
                        remaining.is_finite() && remaining > 0.0 && remaining <= 30.0,
                        "delta {delta} changed the 30 s wait to {remaining}"
                    );
                }
                other => panic!("delta {delta} lost the wait: {other:?}"),
            }
            ScriptVm::from_snapshot(program.clone(), NativeRegistry::new(), &snapshot)
                .unwrap_or_else(|error| panic!("delta {delta}: snapshot must restore: {error:?}"));
        }
    }

    #[test]
    fn budget_exhaustion_suspends_vm_fiber() {
        let mut builder = ScriptProgramBuilder::new().globals(2);
        let record = builder.native("record", 1);
        emit(
            &mut builder,
            &[
                Instruction::PushInt(0),
                Instruction::StoreGlobal(0),
                Instruction::PushInt(20),
                Instruction::StoreGlobal(1),
            ],
        );

        let head = builder.position();
        emit(
            &mut builder,
            &[
                Instruction::LoadGlobal(0),
                Instruction::LoadGlobal(1),
                Instruction::Add,
                Instruction::StoreGlobal(0),
                Instruction::LoadGlobal(1),
                Instruction::PushInt(1),
                Instruction::Sub,
                Instruction::StoreGlobal(1),
                Instruction::LoadGlobal(1),
                Instruction::PushInt(0),
                Instruction::Eq,
            ],
        );
        let jump_position = builder.position();
        let offset =
            head as i64 - (jump_position + Instruction::JumpIfFalse(0).encoded_len()) as i64;
        builder.emit(Instruction::JumpIfFalse(offset as i32));
        builder.emit(Instruction::LoadGlobal(0));
        builder.emit(Instruction::CallNative {
            index: record,
            argc: 1,
        });
        builder.emit(Instruction::Return);

        let mut registry = NativeRegistry::new();
        registry.register("record", 1, |ctx: &mut NativeContext<'_>| {
            let value = ctx.int_arg(0)?;
            ctx.context.set_global("RESULT", value);
            Ok(())
        });

        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm(
            "LongLoop",
            ScriptVm::new(builder.build(), registry).with_instruction_budget(16),
        );

        let mut ticks = 0;
        while manager.vm(id).is_some() && ticks < 1_000 {
            manager.update(0.016);
            ticks += 1;
        }

        assert!(manager.vm(id).is_none(), "VM fiber should finish, not leak");
        assert!(ticks > 1, "the loop must span multiple budget slices");
        assert_eq!(manager.context.get_global("RESULT"), 210);
    }

    #[test]
    fn fault_is_terminal_and_not_resumed() {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushInt(10),
                Instruction::PushInt(0),
                Instruction::Div,
                Instruction::PushInt(99),
                Instruction::Return,
            ],
        );

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        let error = vm.run(&mut context).expect_err("division by zero");
        assert_eq!(error, ScriptError::DivisionByZero);
        assert_eq!(vm.status(), VmStatus::Finished);
        assert_eq!(vm.last_error(), Some(&ScriptError::DivisionByZero));

        let executed = vm.instructions_executed();
        assert_eq!(vm.run(&mut context).expect("terminal"), VmStatus::Finished);
        assert_eq!(vm.instructions_executed(), executed);
        assert_eq!(vm.last_error(), Some(&ScriptError::DivisionByZero));
    }

    // -- Regression tests for the VM2 review findings ----------------------

    fn wait_seconds_program(seconds: f32) -> ScriptProgram {
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::PushFloat(seconds),
                Instruction::WaitSeconds,
                Instruction::PushInt(1),
                Instruction::Return,
            ],
        );
        builder.build()
    }

    #[test]
    fn snapshot_after_fiber_handoff_keeps_the_pending_wait() {
        // VM2-01: the wait handed to the fiber must survive a snapshot.
        let program = wait_seconds_program(30.0);
        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm(
            "Waiter",
            ScriptVm::new(program.clone(), NativeRegistry::new()),
        );
        manager.update(0.016);

        let snapshot = manager.vm(id).expect("vm fiber").snapshot();
        assert_eq!(snapshot.status, VmStatus::Waiting);
        assert_eq!(snapshot.wait, Some(ScriptWaitSnapshot::Seconds(30.0)));

        // The remaining wait is tracked exactly while the fiber waits.
        manager.update(1.0);
        let later = manager.vm(id).expect("vm fiber").snapshot();
        match later.wait {
            Some(ScriptWaitSnapshot::Seconds(remaining)) => {
                assert!((remaining - 29.0).abs() < 0.01, "remaining {remaining}");
            }
            other => panic!("expected a Seconds wait, got {other:?}"),
        }

        // Restoring into a fresh manager must resume the wait, not skip it.
        let mut restored_manager = ScriptManager::new();
        let restored_id =
            restored_manager.spawn_vm("Restored", ScriptVm::new(program, NativeRegistry::new()));
        restored_manager
            .vm_mut(restored_id)
            .expect("vm fiber")
            .restore_snapshot(&snapshot)
            .expect("restore");

        restored_manager.update(0.016);
        let restored = restored_manager.vm(restored_id).expect("still waiting");
        assert_eq!(restored.status(), VmStatus::Waiting);
        assert!(
            restored.stack().is_empty(),
            "the post-wait PushInt must not have run: {:?}",
            restored.stack()
        );

        // A large update finally passes the wait and runs the rest.
        restored_manager.update(31.0);
        assert!(restored_manager.vm(restored_id).is_none());
    }

    /// VM2-10 (decided, not deferred): a `WaitUntilCondition` whose global is
    /// already set still costs exactly one tick, because `tick` reports the
    /// wait it just armed before evaluating it. Pinning the latency keeps a
    /// script's frame count independent of when the host set the global.
    #[test]
    fn wait_until_on_an_already_true_global_costs_exactly_one_tick() {
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );
        let program = builder.build();
        let mut ctx = ScriptContext::new();
        ctx.set_global("FLAG", 1);
        let mut vm = ScriptVm::new(program, NativeRegistry::new());

        // Tick 1 reaches the wait and reports it without evaluating it.
        assert!(matches!(vm.tick(&mut ctx), ScriptYield::WaitUntil(_)));
        assert_eq!(vm.status(), VmStatus::Waiting);
        assert!(
            vm.stack().is_empty(),
            "the post-wait PushInt must not run in the waiting tick: {:?}",
            vm.stack()
        );

        // Tick 2 re-checks the live context, so the fiber resumes and finishes.
        assert!(matches!(vm.tick(&mut ctx), ScriptYield::Done));
        assert_eq!(vm.stack(), &[ScriptValue::Int(7)]);
    }

    #[test]
    fn snapshot_after_wait_until_handoff_keeps_the_predicate() {
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );
        let program = builder.build();
        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm(
            "Until",
            ScriptVm::new(program.clone(), NativeRegistry::new()),
        );
        manager.update(0.016);

        let snapshot = manager.vm(id).expect("vm fiber").snapshot();
        assert_eq!(
            snapshot.wait,
            Some(ScriptWaitSnapshot::Until("FLAG".to_string()))
        );

        let mut restored_manager = ScriptManager::new();
        let restored_id =
            restored_manager.spawn_vm("Restored", ScriptVm::new(program, NativeRegistry::new()));
        restored_manager
            .vm_mut(restored_id)
            .expect("vm fiber")
            .restore_snapshot(&snapshot)
            .expect("restore");

        // The global was never set: the restored fiber must keep waiting.
        for _ in 0..5 {
            restored_manager.update(0.016);
        }
        assert!(
            restored_manager.vm(restored_id).is_some(),
            "must still wait"
        );

        restored_manager.context.set_global("FLAG", 1);
        restored_manager.update(0.016);
        assert!(restored_manager.vm(restored_id).is_none(), "must finish");
    }

    #[test]
    fn double_tick_does_not_resume_past_a_false_wait_until() {
        // VM2-01 (P07c): a bare tick must re-check the wait, not resume past it.
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );
        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        assert!(matches!(vm.tick(&mut context), ScriptYield::WaitUntil(_)));
        assert!(matches!(vm.tick(&mut context), ScriptYield::WaitUntil(_)));
        assert!(vm.stack().is_empty(), "must not execute past the wait");
        context.set_global("FLAG", 1);
        assert!(matches!(vm.tick(&mut context), ScriptYield::Done));
        assert_eq!(vm.stack(), &[ScriptValue::Int(7)]);
    }

    #[test]
    fn restore_into_live_fiber_resyncs_a_wait_until() {
        // VM-W1: restoring a `WaitUntilCondition` snapshot over a live fiber
        // that is timing `WaitSeconds` must not resume past the restored wait
        // when its global was never set.
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushFloat(30.0),
                Instruction::WaitSeconds,
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );
        let program = builder.build();

        // Produce an `Until` snapshot on a standalone VM of the same program.
        let mut until_vm = ScriptVm::new(program.clone(), NativeRegistry::new());
        let mut until_context = ScriptContext::new();
        assert_eq!(
            until_vm.run(&mut until_context).expect("wait seconds"),
            VmStatus::Waiting
        );
        until_context.delta_time = 60.0;
        assert_eq!(
            until_vm.run(&mut until_context).expect("wait until"),
            VmStatus::Waiting
        );
        let until_snapshot = until_vm.snapshot();
        assert_eq!(
            until_snapshot.wait,
            Some(ScriptWaitSnapshot::Until("FLAG".to_string()))
        );

        // A live fiber is waiting on the seconds timer.
        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm("Live", ScriptVm::new(program, NativeRegistry::new()));
        manager.update(0.016);
        assert_eq!(
            manager.vm(id).expect("vm fiber").status(),
            VmStatus::Waiting
        );

        manager
            .restore_vm_snapshot(id, &until_snapshot)
            .expect("fiber exists")
            .expect("restore");

        // Large deltas would have elapsed the old seconds timer; the restored
        // `Until` must keep waiting because FLAG is still 0.
        for _ in 0..5 {
            manager.update(100.0);
        }
        let vm = manager.vm(id).expect("must still be waiting");
        assert_eq!(vm.status(), VmStatus::Waiting);
        assert!(
            vm.stack().is_empty(),
            "must not execute past the restored wait: {:?}",
            vm.stack()
        );

        manager.context.set_global("FLAG", 1);
        manager.update(0.016);
        assert!(manager.vm(id).is_none(), "must finish once FLAG is set");
    }

    #[test]
    fn bare_vm_restore_into_live_fiber_is_adopted_on_the_next_tick() {
        // VM-W1: even the raw `vm_mut().restore_snapshot` path must not lose a
        // restored wait, because the fiber adopts the VM's wait each tick.
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushFloat(30.0),
                Instruction::WaitSeconds,
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );
        let program = builder.build();

        let mut until_vm = ScriptVm::new(program.clone(), NativeRegistry::new());
        let mut until_context = ScriptContext::new();
        assert_eq!(
            until_vm.run(&mut until_context).expect("wait seconds"),
            VmStatus::Waiting
        );
        until_context.delta_time = 60.0;
        assert_eq!(
            until_vm.run(&mut until_context).expect("wait until"),
            VmStatus::Waiting
        );
        let until_snapshot = until_vm.snapshot();

        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm("Live", ScriptVm::new(program, NativeRegistry::new()));
        manager.update(0.016);
        manager
            .vm_mut(id)
            .expect("vm fiber")
            .restore_snapshot(&until_snapshot)
            .expect("restore");

        for _ in 0..5 {
            manager.update(100.0);
        }
        let vm = manager.vm(id).expect("must still be waiting");
        assert_eq!(vm.status(), VmStatus::Waiting);
        assert!(vm.stack().is_empty(), "must not execute past the wait");

        manager.context.set_global("FLAG", 1);
        manager.update(0.016);
        assert!(manager.vm(id).is_none(), "must finish once FLAG is set");
    }

    #[test]
    fn run_after_wait_handoff_does_not_resume_past_it() {
        // VM-W2: `run` must honour a retained wait exactly like `tick`.
        let mut builder = ScriptProgramBuilder::new();
        let flag = builder.string("FLAG");
        emit(
            &mut builder,
            &[
                Instruction::PushString(flag),
                Instruction::WaitUntilCondition,
                Instruction::PushInt(7),
                Instruction::Return,
            ],
        );
        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let mut context = ScriptContext::new();
        assert!(matches!(vm.tick(&mut context), ScriptYield::WaitUntil(_)));

        // The global is still 0: run must return the wait, not execute past it.
        assert_eq!(
            vm.run(&mut context).expect("re-check wait"),
            VmStatus::Waiting
        );
        assert_eq!(vm.status(), VmStatus::Waiting);
        assert!(vm.stack().is_empty(), "must not execute past the wait");

        context.set_global("FLAG", 1);
        assert_eq!(vm.run(&mut context).expect("resume"), VmStatus::Finished);
        assert_eq!(vm.stack(), &[ScriptValue::Int(7)]);
    }

    #[test]
    fn run_after_seconds_handoff_decrements_once_per_call() {
        // VM-W2: a retained `Seconds` wait is decremented once per nonzero run,
        // never cleared.
        let program = wait_seconds_program(2.5);
        let mut vm = ScriptVm::new(program, NativeRegistry::new());
        let mut context = ScriptContext::new();
        assert_eq!(
            vm.run(&mut context).expect("run to wait"),
            VmStatus::Waiting
        );

        context.delta_time = 1.0;
        assert_eq!(
            vm.run(&mut context).expect("still waiting"),
            VmStatus::Waiting
        );
        assert!(vm.stack().is_empty());

        context.delta_time = 2.0;
        assert_eq!(vm.run(&mut context).expect("elapsed"), VmStatus::Finished);
        assert_eq!(vm.stack(), &[ScriptValue::Int(1)]);
    }

    #[test]
    fn restore_into_live_fiber_preserves_the_restored_seconds() {
        // VM-W1: the fiber's private timer must not overwrite the restored wait
        // one tick later (the rollback would otherwise be gone).
        let program = wait_seconds_program(30.0);
        let mut manager = ScriptManager::new();
        let id = manager.spawn_vm("Live", ScriptVm::new(program, NativeRegistry::new()));
        manager.update(0.016);
        let snapshot = manager.vm(id).expect("vm fiber").snapshot();
        assert_eq!(snapshot.wait, Some(ScriptWaitSnapshot::Seconds(30.0)));

        manager.update(1.0);
        match manager.vm(id).expect("vm fiber").snapshot().wait {
            Some(ScriptWaitSnapshot::Seconds(remaining)) => {
                assert!(remaining < 29.5, "fiber consumed a second: {remaining}");
            }
            other => panic!("expected a Seconds wait, got {other:?}"),
        }

        manager
            .restore_vm_snapshot(id, &snapshot)
            .expect("fiber exists")
            .expect("restore");
        manager.update(1.0);
        match manager.vm(id).expect("vm fiber").snapshot().wait {
            Some(ScriptWaitSnapshot::Seconds(remaining)) => {
                assert!(
                    remaining > 28.5,
                    "restored 30s wait was overwritten by the old 29s timer: {remaining}"
                );
            }
            other => panic!("expected a Seconds wait, got {other:?}"),
        }
    }

    #[test]
    fn restore_rejects_mid_instruction_pc_and_return_pc() {
        // VM2-02.
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[
                Instruction::Ret,
                Instruction::PushInt(0x600000),
                Instruction::PushInt(77),
                Instruction::Return,
            ],
        );
        let program = builder.build();
        let mut vm = ScriptVm::new(program, NativeRegistry::new());
        let mut snapshot = vm.snapshot();

        snapshot.pc = 4; // interior of the PushInt at 1
        let error = vm.restore_snapshot(&snapshot).expect_err("interior pc");
        assert!(matches!(error, ScriptError::InvalidSnapshot(_)));

        snapshot.pc = 0;
        snapshot.frames = vec![ScriptFrame {
            return_pc: 4,
            local_base: 0,
            local_count: 0,
        }];
        let error = vm
            .restore_snapshot(&snapshot)
            .expect_err("interior return pc");
        assert!(matches!(error, ScriptError::InvalidSnapshot(_)));

        // A legitimate boundary is accepted.
        snapshot.frames[0].return_pc = 10;
        vm.restore_snapshot(&snapshot).expect("boundary return pc");
    }

    #[test]
    fn mixed_int_float_comparison_is_exact_beyond_2_pow_53() {
        // VM2-03.
        let mut builder = ScriptProgramBuilder::new();
        let two_pow_53 = 9_007_199_254_740_992_i64;
        emit(
            &mut builder,
            &[
                Instruction::PushInt(two_pow_53 + 1),
                Instruction::PushFloat(two_pow_53 as f32),
                Instruction::Eq,
                Instruction::PushInt(two_pow_53 + 1),
                Instruction::PushFloat(two_pow_53 as f32),
                Instruction::Gt,
                Instruction::PushFloat(two_pow_53 as f32),
                Instruction::PushInt(two_pow_53 + 1),
                Instruction::Lt,
                Instruction::PushInt(i64::MAX),
                Instruction::PushFloat(9_223_372_036_854_775_808.0),
                Instruction::Eq,
                Instruction::PushInt(i64::MAX),
                Instruction::PushFloat(9_223_372_036_854_775_808.0),
                Instruction::Lt,
                Instruction::PushInt(i64::MIN + 1),
                Instruction::PushFloat(-9_223_372_036_854_775_808.0),
                Instruction::Eq,
                Instruction::Return,
            ],
        );

        let (vm, _) = run_vm(builder.build(), NativeRegistry::new());
        assert_eq!(
            vm.stack(),
            &[
                ScriptValue::Int(0),
                ScriptValue::Int(1),
                ScriptValue::Int(1),
                ScriptValue::Int(0),
                ScriptValue::Int(1),
                ScriptValue::Int(0),
            ]
        );
    }

    #[test]
    fn mixed_int_float_comparison_handles_fractional_and_non_finite_floats() {
        use std::cmp::Ordering;

        assert_eq!(cmp_int_float(1, 1.5), Some(Ordering::Less));
        assert_eq!(cmp_int_float(2, 1.5), Some(Ordering::Greater));
        assert_eq!(cmp_int_float(-1, -1.5), Some(Ordering::Greater));
        assert_eq!(cmp_int_float(-2, -1.5), Some(Ordering::Less));
        assert_eq!(cmp_int_float(3, 3.0), Some(Ordering::Equal));
        assert_eq!(cmp_int_float(0, -0.0), Some(Ordering::Equal));
        assert_eq!(cmp_int_float(i64::MAX, f32::INFINITY), Some(Ordering::Less));
        assert_eq!(
            cmp_int_float(i64::MIN, f32::NEG_INFINITY),
            Some(Ordering::Greater)
        );
        assert_eq!(cmp_int_float(0, f32::NAN), None);
    }

    #[test]
    fn zero_budget_run_preserves_a_pending_wait() {
        // VM2-04.
        let program = wait_seconds_program(2.5);
        let mut vm = ScriptVm::new(program, NativeRegistry::new());
        let mut context = ScriptContext::new();
        assert_eq!(
            vm.run(&mut context).expect("run to wait"),
            VmStatus::Waiting
        );
        let before = vm.snapshot();

        let error = vm
            .run_with_budget(&mut context, 0)
            .expect_err("zero budget");
        assert_eq!(error, ScriptError::BudgetExhausted { limit: 0 });
        let after = vm.snapshot();
        assert_eq!(after.pc, before.pc);
        assert_eq!(after.instructions_executed, before.instructions_executed);
        assert_eq!(after.wait, before.wait);
        assert_eq!(after.status, VmStatus::Waiting);

        // The wait is still honoured by the next real run.
        match vm.tick(&mut context) {
            ScriptYield::WaitSeconds(seconds) => assert!((seconds - 2.5).abs() < f32::EPSILON),
            _ => panic!("expected the wait to survive a zero-budget run"),
        }
    }

    #[test]
    fn call_with_more_arguments_than_locals_is_rejected() {
        // VM2-05.
        let mut builder = ScriptProgramBuilder::new().locals(2);
        let function_start = (Instruction::PushInt(10).encoded_len()
            + Instruction::PushInt(20).encoded_len()
            + Instruction::PushInt(30).encoded_len()
            + Instruction::PushInt(40).encoded_len()
            + Instruction::Call { target: 0, argc: 4 }.encoded_len())
            as u32;
        emit(
            &mut builder,
            &[
                Instruction::PushInt(10),
                Instruction::PushInt(20),
                Instruction::PushInt(30),
                Instruction::PushInt(40),
                Instruction::Call {
                    target: function_start,
                    argc: 4,
                },
                Instruction::Return,
                Instruction::LoadLocal(3),
                Instruction::Return,
            ],
        );

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let error = vm
            .run(&mut ScriptContext::new())
            .expect_err("argc > locals");
        assert_eq!(error, ScriptError::TooManyArguments { argc: 4, locals: 2 });
        // Arguments are not popped on rejection.
        assert_eq!(vm.stack().len(), 4);
    }

    #[test]
    fn native_return_overflow_fails_before_side_effects() {
        // VM2-06.
        let mut builder = ScriptProgramBuilder::new();
        let bump = builder.native("bump", 0);
        emit(
            &mut builder,
            &[
                Instruction::PushInt(1),
                Instruction::CallNative {
                    index: bump,
                    argc: 0,
                },
                Instruction::Return,
            ],
        );

        let calls = Arc::new(Mutex::new(0));
        let calls_for_native = Arc::clone(&calls);
        let mut registry = NativeRegistry::new();
        registry.register("bump", 0, move |ctx: &mut NativeContext<'_>| {
            *calls_for_native.lock().expect("counter lock") += 1;
            ctx.set_return(99);
            Ok(())
        });

        let mut vm = ScriptVm::new(builder.build(), registry).with_max_stack(1);
        let error = vm.run(&mut ScriptContext::new()).expect_err("overflow");
        assert_eq!(error, ScriptError::StackOverflow { limit: 1 });
        assert_eq!(
            *calls.lock().expect("counter lock"),
            0,
            "native must not run"
        );
        assert_eq!(vm.stack(), &[ScriptValue::Int(1)]);
    }

    #[test]
    fn saturated_instruction_counter_snapshot_is_rejected() {
        // VM2-07.
        let mut vm = ScriptVm::new(
            ScriptProgram {
                code: vec![0x60],
                ..ScriptProgram::default()
            },
            NativeRegistry::new(),
        );
        let mut snapshot = vm.snapshot();
        snapshot.instructions_executed = u64::MAX;
        let error = vm
            .restore_snapshot(&snapshot)
            .expect_err("saturated counter");
        assert!(matches!(error, ScriptError::InvalidSnapshot(_)));
    }

    #[test]
    fn instruction_counter_saturates_instead_of_panicking() {
        // VM2-07: the live counter uses saturating arithmetic.
        let mut builder = ScriptProgramBuilder::new();
        emit(
            &mut builder,
            &[Instruction::PushInt(1), Instruction::Return],
        );
        let program = builder.build();
        let source = ScriptVm::new(program.clone(), NativeRegistry::new());
        let mut snapshot = source.snapshot();
        snapshot.status = VmStatus::Running;
        snapshot.instructions_executed = u64::MAX - 1;
        let mut vm =
            ScriptVm::from_snapshot(program, NativeRegistry::new(), &snapshot).expect("restore");
        assert_eq!(
            vm.run(&mut ScriptContext::new()).expect("run"),
            VmStatus::Finished
        );
        assert_eq!(vm.instructions_executed(), u64::MAX);
    }

    #[test]
    fn restore_rejects_impossible_wait_values() {
        // VM-W3: a restored wait must be a real wait - frames >= 1 and a
        // finite positive duration - otherwise it never elapses or is nonsense.
        let mut builder = ScriptProgramBuilder::new();
        emit(&mut builder, &[Instruction::Return]);
        let program = builder.build();
        let mut vm = ScriptVm::new(program.clone(), NativeRegistry::new());
        let base = vm.snapshot();

        for wait in [
            ScriptWaitSnapshot::Frames(0),
            ScriptWaitSnapshot::Seconds(0.0),
            ScriptWaitSnapshot::Seconds(-1.0),
            ScriptWaitSnapshot::Seconds(f32::NAN),
            ScriptWaitSnapshot::Seconds(f32::INFINITY),
            ScriptWaitSnapshot::Seconds(f32::NEG_INFINITY),
        ] {
            let mut snapshot = base.clone();
            snapshot.status = VmStatus::Waiting;
            snapshot.wait = Some(wait.clone());
            let error = vm.restore_snapshot(&snapshot).expect_err("impossible wait");
            assert!(
                matches!(error, ScriptError::InvalidSnapshot(_)),
                "{wait:?} was rejected with {error:?}"
            );
            assert_eq!(vm.snapshot(), base, "a failed restore must be atomic");
        }

        for wait in [
            ScriptWaitSnapshot::Frames(1),
            ScriptWaitSnapshot::Seconds(0.5),
            ScriptWaitSnapshot::Until("FLAG".to_string()),
        ] {
            let mut snapshot = base.clone();
            snapshot.status = VmStatus::Waiting;
            snapshot.wait = Some(wait.clone());
            let restored = ScriptVm::from_snapshot(program.clone(), NativeRegistry::new(), &snapshot)
                .unwrap_or_else(|error| panic!("{wait:?} should restore: {error:?}"));
            assert_eq!(restored.snapshot(), snapshot);
        }
    }

    #[test]
    fn saturated_instruction_counter_snapshot_restores() {
        // VM-W3: saturation is a live state, so its snapshot must restore and
        // keep saturating instead of panicking (debug) or wrapping (release).
        let mut builder = ScriptProgramBuilder::new();
        emit(&mut builder, &[Instruction::PushInt(1), Instruction::Return]);
        let program = builder.build();
        let source = ScriptVm::new(program.clone(), NativeRegistry::new());
        let mut snapshot = source.snapshot();
        snapshot.status = VmStatus::Running;
        snapshot.instructions_executed = u64::MAX;
        let mut vm = ScriptVm::from_snapshot(program.clone(), NativeRegistry::new(), &snapshot)
            .expect("a saturated counter is a live state");
        assert_eq!(
            vm.run(&mut ScriptContext::new()).expect("run"),
            VmStatus::Finished
        );
        assert_eq!(vm.instructions_executed(), u64::MAX, "must not wrap");

        let saturated = vm.snapshot();
        let restored = ScriptVm::from_snapshot(program, NativeRegistry::new(), &saturated)
            .expect("saturated snapshot round-trips");
        assert_eq!(restored.instructions_executed(), u64::MAX);
    }

    #[test]
    fn restore_rejects_impossible_frames_and_inconsistent_status() {
        // VM2-08.
        let mut builder = ScriptProgramBuilder::new().locals(2);
        emit(&mut builder, &[Instruction::Return]);
        let program = builder.build();
        let mut vm = ScriptVm::new(program, NativeRegistry::new()).with_max_call_depth(4);
        let base = vm.snapshot();

        // Too many frames for the call-depth limit.
        let mut too_deep = base.clone();
        too_deep.frames = (0..5)
            .map(|index| ScriptFrame {
                return_pc: 0,
                local_base: 2 + index,
                local_count: 1,
            })
            .collect();
        too_deep.locals = vec![ScriptValue::Int(0); 7];
        let error = vm.restore_snapshot(&too_deep).expect_err("frame count");
        assert!(matches!(error, ScriptError::InvalidSnapshot(_)));

        // Frame local counts outside `program.locals..=max(locals, 255)`.
        for local_count in [1, 256] {
            let mut bad_frame = base.clone();
            bad_frame.frames = vec![ScriptFrame {
                return_pc: 0,
                local_base: 2,
                local_count,
            }];
            bad_frame.locals = vec![ScriptValue::Int(0); 2 + local_count];
            let error = vm.restore_snapshot(&bad_frame).expect_err("local count");
            assert!(matches!(error, ScriptError::InvalidSnapshot(_)));
        }

        // Inconsistent status/wait/error combinations.
        let mut finished_with_wait = base.clone();
        finished_with_wait.status = VmStatus::Finished;
        finished_with_wait.wait = Some(ScriptWaitSnapshot::Frames(1));
        assert!(matches!(
            vm.restore_snapshot(&finished_with_wait),
            Err(ScriptError::InvalidSnapshot(_))
        ));

        let mut waiting_without_wait = base.clone();
        waiting_without_wait.status = VmStatus::Waiting;
        assert!(matches!(
            vm.restore_snapshot(&waiting_without_wait),
            Err(ScriptError::InvalidSnapshot(_))
        ));

        let mut ready_with_error = base.clone();
        ready_with_error.last_error = Some(ScriptError::DivisionByZero);
        assert!(matches!(
            vm.restore_snapshot(&ready_with_error),
            Err(ScriptError::InvalidSnapshot(_))
        ));

        // A live budget pause is `Running + BudgetExhausted + no wait`.
        let mut paused = base.clone();
        paused.status = VmStatus::Running;
        paused.last_error = Some(ScriptError::BudgetExhausted { limit: 8 });
        vm.restore_snapshot(&paused).expect("budget pause is legal");
    }

    #[test]
    fn not_taken_jump_if_false_still_validates_its_target() {
        // VM2-09.
        let mut builder = ScriptProgramBuilder::new();
        builder.emit(Instruction::PushInt(1));
        builder.emit(Instruction::JumpIfFalse(1));
        builder.emit(Instruction::PushInt(0));
        builder.emit(Instruction::Return);

        let mut vm = ScriptVm::new(builder.build(), NativeRegistry::new());
        let error = vm
            .run(&mut ScriptContext::new())
            .expect_err("invalid target");
        assert_eq!(error, ScriptError::InvalidJump(1));
        // The condition is restored so the faulted VM stays inspectable.
        assert_eq!(vm.stack(), &[ScriptValue::Int(1)]);
    }
}
