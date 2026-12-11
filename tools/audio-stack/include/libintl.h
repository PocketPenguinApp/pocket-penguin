/* Android has no gettext and the audio stack ships no translations: every message passes
 * through untranslated. */
#ifndef POCKET_PENGUIN_LIBINTL_H
#define POCKET_PENGUIN_LIBINTL_H
#define gettext(msgid) ((char *) (msgid))
#define dgettext(domain, msgid) ((void) (domain), (char *) (msgid))
#define dcgettext(domain, msgid, category) ((void) (domain), (void) (category), (char *) (msgid))
#define ngettext(msgid, plural, n) ((n) == 1 ? (char *) (msgid) : (char *) (plural))
#define dngettext(domain, msgid, plural, n) ((void) (domain), ngettext (msgid, plural, n))
#define dcngettext(domain, msgid, plural, n, category) \
    ((void) (domain), (void) (category), ngettext (msgid, plural, n))
#define textdomain(domain) ((char *) (domain))
#define bindtextdomain(domain, dir) ((void) (domain), (char *) (dir))
#define bind_textdomain_codeset(domain, codeset) ((void) (domain), (char *) (codeset))
#endif
