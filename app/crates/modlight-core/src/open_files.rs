//! Which files programs have open for writing, from the system's own list of processes
//! (`libproc`). What other accounts have open cannot be asked.
//!
//! With a thousand programs and thirteen thousand files that is 30 ms. But the kernel
//! answers for a file when its disk does: one question about a file on an exFAT disk that
//! somebody was writing to took 191 seconds, and a watched folder, or a recording that was
//! left behind, waited as long on another disk. So nobody waits for an answer that does not
//! come: it is left to the thread that asked, and not asked for again before it is there.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A file as the kernel tells it apart: the disk's number and the file's on it.
pub type FileId = (u32, u64);
/// A file some program has open: the process, and the file's number there.
type Descriptor = (i32, i32);

/// How long there may be no answer at all before what was asked is left.
const PATIENCE: Duration = Duration::from_secs(1);
/// How many go on asking then.
const MORE: usize = 16;
/// So many questions without an answer are enough.
const AT_MOST: usize = 128;

/// The files that are open for writing, as far as the kernel said.
#[derive(Debug)]
pub struct Writers {
    files: HashSet<FileId>,
    known: Known,
}

/// What a file that is not among them can still be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
    /// Nobody writes to it.
    All,
    /// All were asked for, and some not answered: those lie on a disk that is busy.
    AllOfPromptDisks,
    /// Not all were asked for.
    Some,
}

impl Writers {
    /// Whether somebody writes to a file, or may do.
    pub fn may_have(&self, file: FileId) -> bool {
        self.files.contains(&file)
            || match self.known {
                Known::All => false,
                Known::AllOfPromptDisks => !is_prompt(file.0),
                Known::Some => true,
            }
    }
}

/// The files that are open for writing now.
pub fn writers() -> Writers {
    static KERNEL: LazyLock<Arc<Questions>> = LazyLock::new(|| Questions::to(PATIENCE, ask));
    KERNEL.answers(descriptors())
}

/// Whether a disk is of the Mac's own kind, for which the kernel answers at once: a file that
/// it did not answer for is not there. The system's list says so without asking the disks,
/// one of which is too busy to answer that either.
fn is_prompt(disk: u32) -> bool {
    let mut disks: Vec<libc::statfs> = Vec::new();
    // SAFETY: the call is given the length of the buffer it may fill, in bytes, and only what
    // it says it wrote is read. A disk's number is two numbers, the first of them the one its
    // files carry.
    unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        disks.reserve(count.max(0) as usize + 8);
        let room = i32::try_from(disks.capacity() * size_of::<libc::statfs>()).unwrap_or(0);
        let count = libc::getfsstat(disks.as_mut_ptr(), room, libc::MNT_NOWAIT);
        disks.set_len((count.max(0) as usize).min(disks.capacity()));
        disks.iter().any(|one| {
            let [number, _] = std::mem::transmute::<libc::fsid_t, [i32; 2]>(one.f_fsid);
            let kind = one.f_fstypename.map(|c| c as u8);
            number as u32 == disk && (kind.starts_with(b"apfs\0") || kind.starts_with(b"hfs\0"))
        })
    }
}

struct Questions {
    patience: Duration,
    ask: Box<dyn Fn(Descriptor) -> Option<FileId> + Send + Sync>,
    /// What is asked and not answered yet, and since when.
    open: Mutex<HashMap<Descriptor, Instant>>,
}

/// One look at all of them.
struct Look {
    descriptors: Vec<Descriptor>,
    next: AtomicUsize,
}

impl Questions {
    fn to(
        patience: Duration,
        ask: impl Fn(Descriptor) -> Option<FileId> + Send + Sync + 'static,
    ) -> Arc<Questions> {
        Arc::new(Questions {
            patience,
            ask: Box::new(ask),
            open: Mutex::default(),
        })
    }

    fn open(&self) -> MutexGuard<'_, HashMap<Descriptor, Instant>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn answers(self: &Arc<Self>, mut descriptors: Vec<Descriptor>) -> Writers {
        let count = descriptors.len();
        {
            let open = self.open();
            let is_left = |since: &Instant| since.elapsed() >= self.patience;
            descriptors.retain(|descriptor| !open.get(descriptor).is_some_and(is_left));
        }
        let mut files = HashSet::new();
        let mut known = if descriptors.len() == count {
            Known::All
        } else {
            Known::AllOfPromptDisks
        };
        // Those that have been answered, or left.
        let mut settled = vec![false; descriptors.len()];
        let mut waiting = settled.len();
        let look = Arc::new(Look {
            descriptors,
            next: AtomicUsize::new(0),
        });
        let (tell, answers) = mpsc::channel();
        let mut askers = 1;
        while waiting > 0 {
            let started = (0..askers).filter(|_| self.start_asking(&look, &tell));
            if started.count() == 0 {
                known = Known::Some;
                break;
            }
            while waiting > 0
                && let Ok((which, file)) = answers.recv_timeout(self.patience)
            {
                files.extend(file);
                waiting -= usize::from(!std::mem::replace(&mut settled[which], true));
            }
            if waiting > 0 {
                known = Known::AllOfPromptDisks;
                let asked = look.next.load(Ordering::SeqCst).min(settled.len());
                for one in &mut settled[..asked] {
                    waiting -= usize::from(!std::mem::replace(one, true));
                }
                if waiting > 0 && self.open().len() >= AT_MOST {
                    known = Known::Some;
                    break;
                }
                askers = MORE;
            }
        }
        Writers { files, known }
    }

    /// A thread that asks for one after the other, and tells. False when there is none to
    /// be had.
    fn start_asking(
        self: &Arc<Self>,
        look: &Arc<Look>,
        tell: &Sender<(usize, Option<FileId>)>,
    ) -> bool {
        let (questions, look, tell) = (self.clone(), look.clone(), tell.clone());
        let asking = move || {
            loop {
                let which = look.next.fetch_add(1, Ordering::SeqCst);
                let Some(&descriptor) = look.descriptors.get(which) else {
                    return;
                };
                questions.open().insert(descriptor, Instant::now());
                let file = (questions.ask)(descriptor);
                questions.open().remove(&descriptor);
                if tell.send((which, file)).is_err() {
                    // It took too long: nobody listens.
                    return;
                }
            }
        };
        let thread = std::thread::Builder::new().name("open files".into());
        thread.stack_size(128 * 1024).spawn(asking).is_ok()
    }
}

/// Every file every program has open.
fn descriptors() -> Vec<Descriptor> {
    use libc::{c_int, c_void, proc_fdinfo, proc_listallpids, proc_pidinfo};
    let bytes = |len: usize, one: usize| c_int::try_from(len * one).unwrap_or(c_int::MAX);
    let mut found = Vec::new();
    // SAFETY: every call is given the length of the buffer it may fill, in bytes, and only
    // what it says it wrote is read.
    unsafe {
        let count = proc_listallpids(std::ptr::null_mut(), 0).max(0) as usize;
        // Some may start in between.
        let mut pids = vec![0 as c_int; count + 64];
        let room = bytes(pids.len(), size_of::<c_int>());
        let count = proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), room).max(0) as usize;
        pids.truncate(count);
        let mut open: Vec<proc_fdinfo> = Vec::new();
        for pid in pids {
            let size = proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0);
            let Ok(size) = usize::try_from(size) else {
                continue;
            };
            open.clear();
            open.reserve(size / size_of::<proc_fdinfo>() + 16);
            let filled = proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                open.as_mut_ptr().cast::<c_void>(),
                bytes(open.capacity(), size_of::<proc_fdinfo>()),
            );
            let filled = filled.max(0) as usize / size_of::<proc_fdinfo>();
            open.set_len(filled.min(open.capacity()));
            let files = open
                .iter()
                .filter(|one| one.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32);
            found.extend(files.map(|one| (pid, one.proc_fd)));
        }
    }
    found
}

/// The file behind a descriptor when it is open for writing.
fn ask((pid, descriptor): Descriptor) -> Option<FileId> {
    use libc::{c_int, c_void, proc_pidfdinfo};
    /// `struct proc_fileinfo` and `struct vnode_fdinfo` of `<sys/proc_info.h>`.
    #[repr(C)]
    struct FileInfo {
        openflags: u32,
        status: u32,
        offset: i64,
        kind: i32,
        guardflags: u32,
    }
    #[repr(C)]
    struct VnodeFdInfo {
        file: FileInfo,
        vnode: libc::vnode_info,
    }
    const PROC_PIDFDVNODEINFO: c_int = 1;
    /// `FWRITE` of `<sys/fcntl.h>`.
    const FWRITE: u32 = 2;

    let size = c_int::try_from(size_of::<VnodeFdInfo>()).ok()?;
    // SAFETY: the call is given the length of the buffer it may fill, which is plain numbers,
    // so zeroes are a value of it.
    unsafe {
        let mut info: VnodeFdInfo = std::mem::zeroed();
        let filled = proc_pidfdinfo(
            pid,
            descriptor,
            PROC_PIDFDVNODEINFO,
            (&raw mut info).cast::<c_void>(),
            size,
        );
        let stat = &info.vnode.vi_stat;
        (filled == size && info.file.openflags & FWRITE != 0)
            .then_some((stat.vst_dev, stat.vst_ino))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;

    /// One file on a busy exFAT disk, and nothing left behind was brought in, nor a watched
    /// file sent, for the 47 to 191 seconds the kernel took to answer for it.
    #[test]
    fn a_silent_disk_keeps_nobody_waiting() {
        let is_silent = |descriptor: Descriptor| descriptor.1 % 10 == 7;
        let disk = Arc::new((Mutex::new(true), Condvar::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let questions = {
            let (disk, asked) = (disk.clone(), asked.clone());
            Questions::to(Duration::from_secs(1), move |descriptor| {
                asked.lock().unwrap().push(descriptor);
                if is_silent(descriptor) {
                    let (busy, change) = &*disk;
                    let _unused = change
                        .wait_while(busy.lock().unwrap(), |busy| *busy)
                        .unwrap();
                }
                Some((1, descriptor.1 as u64))
            })
        };
        let all: Vec<Descriptor> = (0..100).map(|number| (1, number)).collect();
        let started = Instant::now();
        let first = questions.answers(all.clone());
        assert_eq!(first.known, Known::AllOfPromptDisks);
        assert_eq!(first.files.len(), 90);
        assert!(first.files.iter().all(|file| file.1 % 10 != 7));
        assert!(started.elapsed() < Duration::from_secs(20));

        // They are not asked again while they do not answer, and cost nothing more.
        asked.lock().unwrap().clear();
        let second = questions.answers(all.clone());
        assert_eq!(second.known, Known::AllOfPromptDisks);
        assert_eq!(second.files.len(), 90);
        assert!(!asked.lock().unwrap().iter().copied().any(is_silent));

        // The disk has the time again.
        *disk.0.lock().unwrap() = false;
        disk.1.notify_all();
        loop {
            let last = questions.answers(all.clone());
            if last.known == Known::All {
                assert_eq!(last.files.len(), 100);
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "{last:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(questions.open().is_empty());
        assert_eq!(questions.answers(Vec::new()).known, Known::All);
    }

    /// Where nothing answers at all, the questions come to an end too.
    #[test]
    fn nobody_asks_without_end() {
        let end = Arc::new((Mutex::new(false), Condvar::new()));
        let questions = {
            let end = end.clone();
            Questions::to(Duration::from_millis(50), move |_| {
                let (is_over, change) = &*end;
                let _unused = change
                    .wait_while(is_over.lock().unwrap(), |over| !*over)
                    .unwrap();
                None
            })
        };
        let all = |count| {
            (0..count)
                .map(|number| (1, number))
                .collect::<Vec<Descriptor>>()
        };
        let found = questions.answers(all(1000));
        assert_eq!((found.known, found.files.len()), (Known::Some, 0));
        let asked = questions.open().len();
        assert!((AT_MOST..AT_MOST + MORE).contains(&asked), "{asked}");
        *end.0.lock().unwrap() = true;
        end.1.notify_all();
    }

    /// What the kernel did not answer for is taken for a file somebody writes to only where
    /// it can be one.
    #[test]
    fn a_file_on_a_macs_own_disk_waits_for_no_other_disk() {
        use std::os::unix::fs::MetadataExt;
        let disk = |path| std::fs::metadata(path).unwrap().dev() as u32;
        let folder = tempfile::tempdir().unwrap();
        let (here, elsewhere) = (disk(folder.path()), disk(std::path::Path::new("/dev")));
        assert!(is_prompt(here));
        assert!(!is_prompt(elsewhere));
        assert!(!is_prompt(u32::MAX));

        let may_have = |known, disk| {
            let files = HashSet::from([(disk, 7)]);
            let writers = Writers { files, known };
            assert!(writers.may_have((disk, 7)));
            writers.may_have((disk, 8))
        };
        assert!(!may_have(Known::All, here) && !may_have(Known::All, elsewhere));
        assert!(!may_have(Known::AllOfPromptDisks, here));
        assert!(may_have(Known::AllOfPromptDisks, elsewhere));
        assert!(may_have(Known::Some, here) && may_have(Known::Some, elsewhere));
    }
}
