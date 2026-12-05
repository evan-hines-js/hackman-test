// libkrun takes ownership of the calling process. All VM devices belong to one job.
#include <errno.h>
#include <libkrun.h>
#include <stdio.h>
#include <string.h>

#define CHECK(call) do { int r = (call); if (r < 0) { \
    fprintf(stderr, "%s: %s\n", #call, strerror(-r)); return 1; } } while (0)

int main(int argc, char **argv) {
    if (argc != 4 || (strcmp(argv[3], "offline") && strcmp(argv[3], "inet"))) return 2;
    int ctx = krun_create_ctx();
    CHECK(ctx);
    CHECK(krun_set_vm_config(ctx, 1, 768));
    CHECK(krun_disable_implicit_vsock(ctx));
    if (!strcmp(argv[3], "inet")) {
        const char *ports[] = {NULL};
        CHECK(krun_add_vsock(ctx, KRUN_TSI_HIJACK_INET));
        CHECK(krun_set_port_map(ctx, ports));
    }
    CHECK(krun_add_disk2(ctx, "root", argv[1], KRUN_DISK_FORMAT_QCOW2, false));
    CHECK(krun_add_disk(ctx, "job", argv[2], true));
    CHECK(krun_set_root_disk_remount(ctx, "/dev/vda", "ext4", NULL));
    const char *args[] = {"/opt/brokkr/job.mjs", NULL};
    const char *env[] = {"PATH=/usr/local/bin:/usr/bin:/bin", "HOME=/tmp/home", NULL};
    CHECK(krun_set_workdir(ctx, "/"));
    CHECK(krun_set_exec(ctx, "/usr/local/bin/node", args, env));
    CHECK(krun_start_enter(ctx));
    return 0;
}
