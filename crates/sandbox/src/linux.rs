//! Landlock for files, and seccomp for everything else that the system can do.

use crate::Error;
use landlock::{
    ABI, Access, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus,
    path_beneath_rules,
};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen::Dword, SeccompCmpArgLen::Qword, SeccompCmpOp,
    SeccompCondition, SeccompFilter, SeccompRule,
};
use std::path::PathBuf;

pub fn enter(paths: &[PathBuf]) -> Result<(), Error> {
    give_up_files(paths).map_err(|error| Error(format!("Landlock: {error}")))?;
    give_up_calls().map_err(|error| Error(format!("seccomp: {error}")))
}

fn give_up_files(paths: &[PathBuf]) -> Result<(), String> {
    // This much is on every kernel that has it at all.
    let least = AccessFs::from_all(ABI::V1);
    let ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(least)
        .and_then(|rules| {
            // Newer ones can do more.
            rules.set_compatibility(CompatLevel::BestEffort).handle_access(AccessFs::from_all(ABI::V5))
        })
        .and_then(Ruleset::create)
        .and_then(|rules| {
            // Folders that are not there are left out.
            rules.add_rules(path_beneath_rules(paths, AccessFs::ReadFile | AccessFs::ReadDir))
        });
    let status = ruleset.and_then(|rules| rules.restrict_self()).map_err(|error| error.to_string())?;
    if status.ruleset == RulesetStatus::NotEnforced || !status.no_new_privs {
        return Err("the system does not enforce it".to_owned());
    }
    Ok(())
}

/// What the engine and the libraries under it call. A process that computes needs
/// little else.
const CALLS: &[i64] = &[
    // Memory.
    libc::SYS_brk,
    libc::SYS_madvise,
    libc::SYS_mremap,
    libc::SYS_munmap,
    // Files that are open, and those that Landlock lets it open.
    libc::SYS_close,
    libc::SYS_dup,
    libc::SYS_faccessat,
    libc::SYS_fcntl,
    libc::SYS_fdatasync,
    libc::SYS_fstat,
    libc::SYS_ftruncate,
    libc::SYS_fsync,
    libc::SYS_getcwd,
    libc::SYS_getdents64,
    libc::SYS_lseek,
    libc::SYS_openat,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_read,
    libc::SYS_readlinkat,
    libc::SYS_readv,
    libc::SYS_statx,
    libc::SYS_write,
    libc::SYS_writev,
    // The channels that it was given.
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_sendmsg,
    libc::SYS_sendto,
    libc::SYS_shutdown,
    // Threads, and waiting.
    libc::SYS_epoll_create1,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    libc::SYS_eventfd2,
    libc::SYS_exit,
    libc::SYS_exit_group,
    libc::SYS_futex,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_membarrier,
    libc::SYS_ppoll,
    libc::SYS_restart_syscall,
    libc::SYS_rseq,
    libc::SYS_sched_getaffinity,
    libc::SYS_sched_yield,
    libc::SYS_set_robust_list,
    // Signals of its own, for when a stack is full.
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sigaltstack,
    // Time and chance.
    libc::SYS_clock_getres,
    libc::SYS_clock_gettime,
    libc::SYS_clock_nanosleep,
    libc::SYS_getrandom,
    libc::SYS_gettimeofday,
    libc::SYS_nanosleep,
];

/// The same with their old names, which newer systems do not have.
#[cfg(target_arch = "x86_64")]
const OLD_CALLS: &[i64] = &[
    libc::SYS_access,
    libc::SYS_epoll_wait,
    libc::SYS_lstat,
    libc::SYS_newfstatat,
    libc::SYS_open,
    libc::SYS_poll,
    libc::SYS_readlink,
    libc::SYS_stat,
    libc::SYS_time,
];
#[cfg(not(target_arch = "x86_64"))]
const OLD_CALLS: &[i64] = &[libc::SYS_newfstatat];

/// The crate does not have this one.
const PR_GET_AUXV: u64 = 0x4155_5856;

fn give_up_calls() -> Result<(), String> {
    let mut rules: std::collections::BTreeMap<i64, Vec<SeccompRule>> =
        CALLS.iter().chain(OLD_CALLS).map(|call| (*call, Vec::new())).collect();
    // Only some ways to call these are fine: argument, mask, value.
    let own = u64::from(std::process::id());
    let some = [
        // Memory with code that was not there before cannot be made.
        (libc::SYS_mmap, 2, Dword, libc::PROT_EXEC as u64, 0),
        (libc::SYS_mprotect, 2, Dword, libc::PROT_EXEC as u64, 0),
        // Threads, but no processes. Libraries that know a newer call for this
        // hear that it does not exist, and use this one.
        (libc::SYS_clone, 0, Qword, libc::CLONE_THREAD as u64, libc::CLONE_THREAD as u64),
        // Names of threads, and what the system said at the start, such as the size
        // of pages.
        (libc::SYS_prctl, 0, Dword, u64::from(u32::MAX), libc::PR_SET_NAME as u64),
        (libc::SYS_prctl, 0, Dword, u64::from(u32::MAX), PR_GET_AUXV),
        // To end itself when something is badly wrong.
        (libc::SYS_tgkill, 0, Dword, u64::from(u32::MAX), own),
        // Asks how large the stack may be, but only for itself, and sets nothing.
        (libc::SYS_prlimit64, 0, Dword, u64::from(u32::MAX), 0),
    ];
    for (call, argument, length, mask, value) in some {
        let is_fine = SeccompCondition::new(argument, length, SeccompCmpOp::MaskedEq(mask), value);
        let mut conditions = vec![is_fine.map_err(|error| error.to_string())?];
        if call == libc::SYS_prlimit64 {
            let sets_nothing = SeccompCondition::new(2, Qword, SeccompCmpOp::Eq, 0);
            conditions.push(sets_nothing.map_err(|error| error.to_string())?);
        }
        let rule = SeccompRule::new(conditions).map_err(|error| error.to_string())?;
        rules.entry(call).or_default().push(rule);
    }
    let architecture = std::env::consts::ARCH.try_into().map_err(|_| "unknown processor".to_owned())?;
    // Whatever else there is does not exist here.
    let otherwise = SeccompAction::Errno(libc::ENOSYS as u32);
    let filter = SeccompFilter::new(rules, otherwise, SeccompAction::Allow, architecture);
    let program: BpfProgram = filter.and_then(SeccompFilter::try_into).map_err(|error| error.to_string())?;
    seccompiler::apply_filter_all_threads(&program).map_err(|error| error.to_string())
}
