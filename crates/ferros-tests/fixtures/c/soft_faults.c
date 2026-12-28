// Code of the `soft_faults` fixture, compiled and linked by `build.rs` (arm64 macOS). It
// is C because each mode needs code a Rust fixture cannot write without `unsafe`.
//
// With `--null-store`, `main` stores through a null pointer (marker `null_store`): a real
// `EXC_BAD_ACCESS` that faults again at the same pc each time it is retried.
//
// The other crashes, one mode each (issue #1401):
//
// - `--write-low`: a store to address 8 (marker `write_low`).
// - `--null-read`: a load from address 0.
// - `--write-read-only`: a store to a string literal, which is mapped read-only.
// - `--jump-null`: a call through a null function pointer.
// - `--missing-function`: a call to a weak function that no library has (marker
//   `call_missing`), which goes through a stub without debug information.
// - `--bad-goto`: a jump, not a call, to an address without code by `bad_goto`, which has a
//   frame (marker `call_goto` in its caller).
// - `--undefined-instruction`: an instruction the processor cannot run.
// - `--large-frames`: `large_frames` calls itself until its stack is used up. Its frame is
//   larger than a page, so the compiler's stack check finds the end of the stack.
// - `--push-overflow`: `push_forever` pushes two registers and calls itself until its stack
//   is used up, so the store that faults has not moved the stack pointer yet.
// - `--write-guard`: a store to the guard area below the stack by a thread that has nearly
//   all of its stack left.
// - `--write-guard-deep`: the same by a thread with less than a page of stack left.
// - `--wild-index`: the same through a computed offset from the stack pointer.
// - `--misaligned`: an atomic load that needs an aligned address, from readable memory.
// - `--protected-local`: a store to a page of a local array that the program protected.
//
// With `--handler-once`, `main` installs a counting SIGUSR1 handler (marker `in_handler`),
// raises SIGUSR1 once, and prints `handler runs: <count>`.
//
// With `--software-exception`, `main` raises an `EXC_SOFTWARE` exception that is not a
// Unix signal (code `EXC_UNIX_ABORT`) on its own thread, by sending a
// `mach_exception_raise` request to the task's `EXC_SOFTWARE` handler (the debugger's
// exception port), and prints `exception reply: <kern_return_t>` once it is answered.
//
// With `--guard-page`, `main` maps two pages, fills the first with 0xa5, makes the
// second `PROT_NONE`, prints `boundary: 0x<address of the second page>` and sleeps
// forever, so a debugger can read across a readable-to-protected page boundary.
// `--guard-page-with-tail` adds a readable third page filled with 0x5a.
// `--read-only-page` maps a page filled with 0xa5 twice: as an ordinary writable page and
// as a permanent view whose maximum protection is read-only, and prints
// `read-only page: 0x<view> backing: 0x<ordinary page>`, so a debugger write to the view
// is refused and its effect on the shared bytes can be read through the ordinary page.
//
// With `--unmap-code`, `main` unmaps the page of `unmapped_code` (never called), which
// sits alone in a segment of its own, prints `unmapped: 0x<address>` and sleeps forever,
// so a debugger cannot restore a breakpoint it planted there (#609).

#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <pthread.h>
#include <stdint.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static volatile sig_atomic_t handler_runs;

static void on_sigusr1(int signal)
{
    handler_runs += signal == SIGUSR1; // BREAK: in_handler
}

// `mach_exception_raise` (MIG id 2405) request and reply, packed to 4 bytes as MIG does.
#pragma pack(push, 4)
typedef struct
{
    mach_msg_header_t head;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t thread;
    mach_msg_port_descriptor_t task;
    NDR_record_t ndr;
    exception_type_t exception;
    mach_msg_type_number_t code_count;
    int64_t code[2];
} raise_request;

typedef struct
{
    mach_msg_header_t head;
    NDR_record_t ndr;
    kern_return_t ret_code;
    mach_msg_trailer_t trailer;
} raise_reply;
#pragma pack(pop)

// `EXC_UNIX_ABORT` from <mach/exception_types.h>.
#define SOFTWARE_CODE 0x10002

static int raise_software_exception(void)
{
    exception_mask_t masks[EXC_TYPES_COUNT];
    mach_port_t handlers[EXC_TYPES_COUNT];
    exception_behavior_t behaviors[EXC_TYPES_COUNT];
    thread_state_flavor_t flavors[EXC_TYPES_COUNT];
    mach_msg_type_number_t count = EXC_TYPES_COUNT;
    kern_return_t kr = task_get_exception_ports(
        mach_task_self(), EXC_MASK_SOFTWARE, masks, &count, handlers, behaviors, flavors);
    if (kr != KERN_SUCCESS || count == 0 || !MACH_PORT_VALID(handlers[0])) {
        printf("no EXC_SOFTWARE handler: %d\n", kr);
        return 1;
    }
    mach_port_t reply_port = mig_get_reply_port();
    union
    {
        raise_request request;
        raise_reply reply;
    } message;
    memset(&message, 0, sizeof message);
    message.request.head.msgh_bits =
        MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE) | MACH_MSGH_BITS_COMPLEX;
    message.request.head.msgh_size = sizeof message.request;
    message.request.head.msgh_remote_port = handlers[0];
    message.request.head.msgh_local_port = reply_port;
    message.request.head.msgh_id = 2405;
    message.request.body.msgh_descriptor_count = 2;
    message.request.thread.name = mach_thread_self();
    message.request.thread.disposition = MACH_MSG_TYPE_COPY_SEND;
    message.request.thread.type = MACH_MSG_PORT_DESCRIPTOR;
    message.request.task.name = mach_task_self();
    message.request.task.disposition = MACH_MSG_TYPE_COPY_SEND;
    message.request.task.type = MACH_MSG_PORT_DESCRIPTOR;
    message.request.ndr = NDR_record;
    message.request.exception = EXC_SOFTWARE;
    message.request.code_count = 2;
    message.request.code[0] = SOFTWARE_CODE;
    message.request.code[1] = 0;
    kr = mach_msg(&message.request.head, MACH_SEND_MSG | MACH_RCV_MSG, sizeof message.request, sizeof message,
                  reply_port, MACH_MSG_TIMEOUT_NONE, MACH_PORT_NULL);
    mach_port_deallocate(mach_task_self(), message.request.thread.name);
    if (kr != MACH_MSG_SUCCESS) {
        printf("exception send failed: %d\n", kr);
        return 1;
    }
    printf("exception reply: %d\n", message.reply.ret_code); // BREAK: after_exception
    return 0;
}

// Alone at the start of segment `__UNMAPPED`, so unmapping its page unmaps no other code.
__attribute__((noinline, used, section("__UNMAPPED,__text,regular,pure_instructions"))) void unmapped_code(void)
{
    handler_runs = 0; // BREAK: unmapped_code
}

static int unmap_code(void)
{
    uintptr_t page = (uintptr_t)vm_page_size;
    void *start = (void *)((uintptr_t)unmapped_code & ~(page - 1));
    if (munmap(start, page) != 0) {
        perror("munmap");
        return 1;
    }
    printf("unmapped: 0x%lx\n", (unsigned long)start);
    fflush(stdout);
    for (;;) {
        sleep(1);
    }
}

static int hold_read_only_page(void)
{
    mach_port_t task = mach_task_self();
    mach_vm_address_t backing = 0;
    kern_return_t kr = mach_vm_allocate(task, &backing, vm_page_size, VM_FLAGS_ANYWHERE);
    if (kr != KERN_SUCCESS) {
        fprintf(stderr, "allocate backing page: %d\n", kr);
        return 1;
    }
    memset((void *)backing, 0xa5, vm_page_size);
    memory_object_size_t size = vm_page_size;
    mach_port_t entry = MACH_PORT_NULL;
    kr = mach_make_memory_entry_64(task, &size, backing, VM_PROT_READ | VM_PROT_WRITE, &entry, MACH_PORT_NULL);
    if (kr != KERN_SUCCESS) {
        fprintf(stderr, "make memory entry: %d\n", kr);
        return 1;
    }
    // The view shares the backing page's memory, is permanent, and has a read-only
    // maximum protection, so VM_PROT_COPY may not add write access to it. A refusal can
    // strip the view's access (macOS 15); the backing page still shows its bytes.
    mach_vm_address_t view = 0;
    kr = mach_vm_map(task, &view, size, 0, VM_FLAGS_ANYWHERE | VM_FLAGS_PERMANENT, entry, 0, FALSE, VM_PROT_READ,
                     VM_PROT_READ, VM_INHERIT_DEFAULT);
    if (kr != KERN_SUCCESS) {
        fprintf(stderr, "map permanent read-only view: %d\n", kr);
        return 1;
    }
    printf("read-only page: 0x%llx backing: 0x%llx\n", view, backing);
    fflush(stdout);
    for (;;) {
        sleep(1);
    }
}

__attribute__((noinline)) static int large_frames(int depth)
{
    volatile char frame[100000];
    frame[depth % sizeof frame] = 1;
    return depth < 0 ? 0 : large_frames(depth + 1) + frame[0];
}

__attribute__((naked, noinline)) static void push_forever(void)
{
    __asm__("stp x29, x30, [sp, #-16]!\n"
            "mov x29, sp\n"
            "bl _push_forever\n");
}

// The lowest address of this thread's stack; the guard area is directly below it.
static volatile char *stack_end(void)
{
    pthread_t self = pthread_self();
    return (volatile char *)pthread_get_stackaddr_np(self) - pthread_get_stacksize_np(self);
}

extern void ferros_missing_function(void) __attribute__((weak_import));

__attribute__((noinline)) static int bad_goto(void *volatile target)
{
    // The call makes the compiler build a frame record.
    if (target == 0) {
        return *stack_end();
    }
    goto *target;
here:
    return target == &&here;
}

__attribute__((noinline)) static int write_guard_deep(volatile char *end)
{
    volatile char frame[64];
    frame[0] = 1;
    if ((uintptr_t)__builtin_frame_address(0) - (uintptr_t)end < 1024) {
        end[-16] = 1;
    }
    return write_guard_deep(end) + frame[0];
}

static int write_protected_local(void)
{
    uintptr_t page = (uintptr_t)vm_page_size;
    volatile char pages[4 * 16384];
    volatile char *middle = (volatile char *)(((uintptr_t)pages + 2 * page) & ~(page - 1));
    if (mprotect((void *)middle, page, PROT_NONE) != 0) {
        perror("mprotect");
        return 1;
    }
    middle[8] = 1;
    return 0;
}

// Runs the crash `mode` names; returns -1 when it names none.
static int crash(const char *mode)
{
    if (strcmp(mode, "--write-low") == 0) {
        *(volatile int *)8 = 1; // BREAK: write_low
        return 0;
    }
    if (strcmp(mode, "--null-read") == 0) {
        return *(volatile int *)0;
    }
    if (strcmp(mode, "--write-read-only") == 0) {
        *(volatile char *)"read-only" = 1;
        return 0;
    }
    if (strcmp(mode, "--jump-null") == 0) {
        void (*volatile function)(void) = 0;
        function();
        return 0;
    }
    if (strcmp(mode, "--missing-function") == 0) {
        ferros_missing_function(); // BREAK: call_missing
        return 0;
    }
    if (strcmp(mode, "--bad-goto") == 0) {
        return bad_goto((void *)0x500000000); // BREAK: call_goto
    }
    if (strcmp(mode, "--undefined-instruction") == 0) {
        __asm__ volatile("udf #0");
        return 0;
    }
    if (strcmp(mode, "--large-frames") == 0) {
        return large_frames(0);
    }
    if (strcmp(mode, "--push-overflow") == 0) {
        push_forever();
        return 0;
    }
    if (strcmp(mode, "--write-guard") == 0) {
        stack_end()[-16] = 1;
        return 0;
    }
    if (strcmp(mode, "--write-guard-deep") == 0) {
        return write_guard_deep(stack_end());
    }
    if (strcmp(mode, "--wild-index") == 0) {
        __asm__ volatile("mov x8, sp\n"
                         "sub x9, %0, x8\n"
                         "str wzr, [sp, x9]\n" ::"r"(stack_end() - 16) : "x8", "x9", "memory");
        return 0;
    }
    if (strcmp(mode, "--misaligned") == 0) {
        static _Alignas(16) char bytes[32];
        unsigned long value;
        __asm__ volatile("ldaxr %0, [%1]" : "=r"(value) : "r"(bytes + 13));
        return value != 0;
    }
    if (strcmp(mode, "--protected-local") == 0) {
        return write_protected_local();
    }
    return -1;
}

int main(int argc, char **argv)
{
    int crashed = argc > 1 ? crash(argv[1]) : -1;
    if (crashed >= 0) {
        return crashed;
    }
    if (argc > 1 && strcmp(argv[1], "--null-store") == 0) {
        volatile int *null = 0;
        *null = 1; // BREAK: null_store
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "--handler-once") == 0) {
        signal(SIGUSR1, on_sigusr1);
        raise(SIGUSR1);
        printf("handler runs: %d\n", (int)handler_runs);
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "--software-exception") == 0) {
        return raise_software_exception();
    }
    if (argc > 1 && strcmp(argv[1], "--read-only-page") == 0) {
        return hold_read_only_page();
    }
    if (argc > 1 && strcmp(argv[1], "--unmap-code") == 0) {
        return unmap_code();
    }
    int readable_tail = argc > 1 && strcmp(argv[1], "--guard-page-with-tail") == 0;
    if (readable_tail || (argc > 1 && strcmp(argv[1], "--guard-page") == 0)) {
        long page = sysconf(_SC_PAGESIZE);
        unsigned char *pages = mmap(NULL, (readable_tail ? 3 : 2) * page,
                                    PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
        if (pages == MAP_FAILED || mprotect(pages + page, page, PROT_NONE) != 0) {
            perror("guard page");
            return 1;
        }
        memset(pages, 0xa5, page);
        if (readable_tail) {
            memset(pages + 2 * page, 0x5a, page);
        }
        printf("boundary: 0x%lx\n", (unsigned long)(pages + page));
        fflush(stdout);
        for (;;) {
            sleep(1);
        }
    }
    // The crash modes are listed at the top of this file.
    printf("usage: --null-store | --handler-once | --software-exception | --guard-page | --guard-page-with-tail | --read-only-page | --unmap-code\n");
    return 2;
}
