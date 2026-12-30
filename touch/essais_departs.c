// cc -Wall -Werror -fsanitize=address,undefined essais_departs.c -o /tmp/e && /tmp/e
#include <stdio.h>
#include <string.h>
#include "departs.h"
static int ko;
static void doit(const char *n, const int64_t *d, int k, int attendu) {  // rend le numéro du départ passé à l'original, 0 sinon
    int64_t t[DEPARTS] = {0};
    int r = 0;
    for (int i = 0; i < k && !r; i++)
        if (departs_rapproches(t, d[i])) r = i + 1;
    if (r != attendu) ko++;
    printf("%s %s (%d)\n", r == attendu ? "OK" : "KO", n, r);
}
#define E(n, a, ...) do { int64_t d[] = {__VA_ARGS__}; doit(n, d, sizeof d / sizeof *d, a); } while (0)
int main(void) {
    E("un seul départ", 0, 9);
    E("arrêts toutes les 5 s : original au 4e", 4, 9, 14, 19, 24);
    E("trois arrêts puis calme", 0, 9, 14, 19, 500, 900);
    E("un arrêt par minute : jamais", 0, 100, 160, 220, 280, 340, 400);
    E("juste sous la minute", 4, 100, 110, 120, 159);
    E("juste à la minute", 0, 100, 110, 120, 160);
    int64_t t[DEPARTS] = {900, 905, 910};
    int r = departs_rapproches(t, 20);
    if (r) ko++;
    printf("%s temps d'un autre démarrage ignorés\n", r ? "KO" : "OK");
    int64_t f[DEPARTS] = {-5, INT64_MAX, INT64_MIN};
    r = departs_rapproches(f, 20);
    if (r) ko++;
    printf("%s fichier abîmé ignoré\n", r ? "KO" : "OK");
    return ko != 0;
}
