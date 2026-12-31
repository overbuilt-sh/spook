// Makes a function that returns 42 and calls it, for escape.rs.
#include <libkern/OSCacheControl.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>

#ifdef __aarch64__
static const unsigned code[] = {0x52800540, 0xd65f03c0};
#else
static const unsigned char code[] = {0xb8, 42, 0, 0, 0, 0xc3};
#endif

int main(int count, char **arguments) {
    size_t size = 1 << 14;
    int is_jit = count > 1 && !strcmp(arguments[1], "jit");
    int access = PROT_READ | PROT_WRITE | (is_jit ? PROT_EXEC : 0);
    void *memory = mmap(0, size, access, MAP_ANON | MAP_PRIVATE | (is_jit ? MAP_JIT : 0), -1, 0);
    if (memory == MAP_FAILED) return 1;
    if (is_jit) pthread_jit_write_protect_np(0);
    memcpy(memory, code, sizeof code);
    if (is_jit) pthread_jit_write_protect_np(1);
    else if (mprotect(memory, size, PROT_READ | PROT_EXEC)) return 1;
    sys_icache_invalidate(memory, sizeof code);
    printf("made, ");
    fflush(stdout);
    if (((int (*)(void))memory)() == 42) printf("ran");
    return 0;
}
