/* SPDX-License-Identifier: AGPL-3.0-only */
#include <stdio.h>
#include <stdlib.h>

int __real_main(int argc, char **argv);

/* Wine may lose buffered diagnostics while unloading the engine DLL. */
int __wrap_main(int argc, char **argv) {
    if (setvbuf(stdout, NULL, _IONBF, 0) != 0) return EXIT_FAILURE;
    int result = __real_main(argc, argv);
    if (result == 0 && (fputs("probe main returned 0\n", stderr) < 0 || fflush(stderr)))
        return EXIT_FAILURE;
    return result;
}
