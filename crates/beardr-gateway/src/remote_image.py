# Runs on the SSH host. Use directory descriptors and atomic no-replace
# publication; testing paths in a shell before opening them would race renames.
import fcntl
import os
import stat
import sys


DIR = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
NEW = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
UID = os.geteuid()


def open_base(path):
    if not path.startswith("/"):
        raise ValueError
    fd = os.open("/", DIR)
    try:
        for part in path.split("/"):
            if part in ("", "."):
                continue
            if part == "..":
                raise ValueError
            child = os.open(part, DIR, dir_fd=fd)
            os.close(fd)
            fd = child
            info = os.fstat(fd)
            if info.st_uid not in (0, UID) or (
                info.st_mode & 0o022 and not info.st_mode & stat.S_ISVTX
            ):
                raise ValueError
        if os.fstat(fd).st_mode & 0o022:
            raise ValueError
        return fd
    except BaseException:
        os.close(fd)
        raise


def private_dir(base):
    try:
        os.mkdir(".beardr", 0o700, dir_fd=base)
    except FileExistsError:
        pass
    fd = os.open(".beardr", DIR, dir_fd=base)
    info = os.fstat(fd)
    if info.st_uid != UID or stat.S_IMODE(info.st_mode) != 0o700:
        os.close(fd)
        raise ValueError
    return fd


def publish(directory, name, temp, write):
    fd = os.open(temp, NEW, 0o600, dir_fd=directory)
    try:
        with os.fdopen(fd, "wb") as out:
            write(out)
            out.flush()
            os.fsync(out.fileno())
        os.link(temp, name, src_dir_fd=directory, dst_dir_fd=directory, follow_symlinks=False)
    finally:
        os.unlink(temp, dir_fd=directory)


def ensure_ignore(directory, temp):
    name = ".gitignore"
    rule = bytes((42, 10))
    # Do not mistake the temporary hard link of a concurrent upload for an
    # unsafe existing .gitignore. Do not hold the lock during the image transfer.
    fcntl.flock(directory, fcntl.LOCK_EX)
    try:
        try:
            entry = os.stat(name, dir_fd=directory, follow_symlinks=False)
        except FileNotFoundError:
            publish(directory, name, temp, lambda out: out.write(rule))
            return
        if (not stat.S_ISREG(entry.st_mode) or entry.st_uid != UID
                or entry.st_mode & 0o022 or entry.st_nlink != 1):
            raise ValueError
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        with os.fdopen(fd, "rb") as existing:
            opened = os.fstat(existing.fileno())
            if (entry.st_dev, entry.st_ino) != (opened.st_dev, opened.st_ino):
                raise ValueError
            if existing.read(3) not in (rule, b"*"):
                raise ValueError
    finally:
        fcntl.flock(directory, fcntl.LOCK_UN)


def copy_image(out, remaining):
    src = sys.stdin.buffer
    while remaining:
        chunk = src.read(min(128 * 1024, remaining))
        if not chunk:
            raise ValueError
        out.write(chunk)
        remaining -= len(chunk)
    if src.read(1):
        raise ValueError


def store(path, name, size):
    os.umask(0o077)
    base = open_base(path)
    try:
        directory = private_dir(base)
    finally:
        os.close(base)
    try:
        ensure_ignore(directory, ".ignore-" + name)
        publish(directory, name, ".upload-" + name, lambda out: copy_image(out, size))
    finally:
        os.close(directory)


try:
    store(sys.argv[1], sys.argv[2], int(sys.argv[3]))
except (OSError, ValueError):
    sys.exit(1)
print(sys.argv[2], flush=True)
