/* glibc functions the audio stack uses that bionic lacks. Included in every file it compiles. */
#ifndef POCKET_PENGUIN_ANDROID_COMPAT_H
#define POCKET_PENGUIN_ANDROID_COMPAT_H
#ifndef __ASSEMBLER__ /* also forced on libffi's assembly */
#include <string.h>

/* A copy of a string on the caller's stack. */
#ifndef strdupa
#define strdupa(s) \
    (__extension__ ({ \
        const char *__strdupa_s = (s); \
        size_t __strdupa_n = strlen (__strdupa_s) + 1; \
        (char *) memcpy (__builtin_alloca (__strdupa_n), __strdupa_s, __strdupa_n); \
    }))
#endif

#endif /* __ASSEMBLER__ */
#endif
