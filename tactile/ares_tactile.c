// SPDX-License-Identifier: Apache-2.0
// Pilote tactile en espace utilisateur du NX779J : remplace /vendor/bin/odm_tsc.
// Écrit d'après le comportement observé (notes/blobs.md). Le calcul des positions reste dans libgdix_*.so (Goodix).
//
// Différences voulues avec l'original :
//  - aucun port réseau : libgdix_tsd ouvre un serveur de mise au point local, inutile ici
//    ayant INTERNET, qui sait donner les positions du doigt et écrire dans la puce. Voir socket() plus bas ;
//  - si le travail s'arrête, le programme sort et init le relance (pause croissante), au lieu de dormir écran mort ;
//  - s'il ne peut pas démarrer, ou s'arrête trois fois en une minute, l'original prend sa place.
#include <android/log.h>
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#include "departs.h"

#define DIRE(n, ...) __android_log_print(ANDROID_LOG_##n, "ares_tactile", __VA_ARGS__)
#define JOURNAUX "/data/vendor/touchscreen/tp_logs/"

// Réglages lus par thp_init. Même disposition que l'original, vérifiée sur la mémoire du programme d'usine.
struct reglages {
    char projet[10];
    char bibliotheques[261];
    char journaux[261];
    char micrologiciel[261];
    uint8_t actif;
    uint32_t niveau;
    uint8_t options[3];
};
_Static_assert(offsetof(struct reglages, bibliotheques) == 0x00a, "bibliotheques");
_Static_assert(offsetof(struct reglages, journaux) == 0x10f, "journaux");
_Static_assert(offsetof(struct reglages, micrologiciel) == 0x214, "micrologiciel");
_Static_assert(offsetof(struct reglages, actif) == 0x319, "actif");
_Static_assert(offsetof(struct reglages, niveau) == 0x31c, "niveau");
_Static_assert(offsetof(struct reglages, options) == 0x320, "options");

static struct reglages reglages = {
    .projet = {'H', '0', '1', '8', 'A', 'M', '2', '9', '0', '0'},  // choisit libgdix_afeH018AM2900.so
    .bibliotheques = "/vendor/lib64/",
    .journaux = JOURNAUX,
    .micrologiciel = "/data/vendor/touchscreen/fw/",
    .actif = 1,
    .niveau = 3,
    .options = {0, 1, 0},
};

// INPUT_AGENT_IOCTL_CMD_SET_COOR du pilote goodix_thp : 472 octets préparés par la bibliothèque.
#define ENVOYER_POSITIONS _IOC(_IOC_READ | _IOC_WRITE, 0xB9, 0x01, 472)
_Static_assert(ENVOYER_POSITIONS == 0xc1d8b901, "ioctl");

static int entree = -1;

// Appelée par la bibliothèque à chaque trame tactile : pas d'allocation, un journal seulement en cas d'erreur.
static int positions(void *trame) {
    int r = ioctl(entree, ENVOYER_POSITIONS, trame);
    if (r) DIRE(ERROR, "envoi des positions : %d, %s", r, strerror(errno));
    return r;
}

// Passe avant celle de la libc pour les bibliothèques chargées ici. liblog garde ses sockets locales.
__attribute__((visibility("default"))) int socket(int domaine, int type, int protocole) {
    if (domaine != AF_UNIX) {
        errno = EACCES;
        return -1;
    }
    return (int)syscall(__NR_socket, domaine, type, protocole);
}

static void vider_journaux(void) {
    DIR *d = opendir(JOURNAUX);
    if (!d) return;
    for (struct dirent *e; (e = readdir(d));)
        if (e->d_type == DT_REG) unlinkat(dirfd(d), e->d_name, 0);
    closedir(d);
}

// Panne avant le premier toucher, ou à répétition : l'original prend la place, sinon l'écran serait mort. Sans droit réseau lui non plus.
static int secours(void) {
    DIRE(ERROR, "passage au programme d'usine");
    execl("/vendor/bin/odm_tsc", "odm_tsc", (char *)0);
    DIRE(ERROR, "programme d'usine impossible : %s", strerror(errno));
    return 1;
}

// Arrêts à répétition, plantage compris : init attendrait jusqu'à une minute, écran mort. Fichier effacé à chaque démarrage
// du téléphone (init.qvymir.touch.rc).
static int trop_d_arrets(void) {
    int64_t t[DEPARTS] = {0};
    struct timespec h;
    clock_gettime(CLOCK_BOOTTIME, &h);
    int f = open("/data/vendor/touchscreen/ares_departs", O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    if (f < 0) return 0;
    if (pread(f, t, sizeof t, 0) != sizeof t) memset(t, 0, sizeof t);
    int r = departs_rapproches(t, h.tv_sec);
    if (pwrite(f, t, sizeof t, 0) != sizeof t) DIRE(WARN, "départs non notés : %s", strerror(errno));
    close(f);
    return r;
}

int main(void) {
    if (trop_d_arrets()) {
        DIRE(ERROR, "trois arrêts en une minute");
        return secours();
    }
    void *b = dlopen("/vendor/lib64/libgdix_tsc.so", RTLD_NOW);
    if (!b) {
        DIRE(ERROR, "%s", dlerror());
        return secours();
    }
    int (*initialiser)(struct reglages *) = (int (*)(struct reglages *))dlsym(b, "thp_init");
    int (*travailler)(void) = (int (*)(void))dlsym(b, "thp_start");
    int (*finir)(void) = (int (*)(void))dlsym(b, "thp_exit");
    void (*rappel)(int (*)(void *)) = (void (*)(int (*)(void *)))dlsym(b, "thp_set_touch_report_callback");
    if (!initialiser || !travailler || !finir || !rappel) {
        DIRE(ERROR, "fonction absente de libgdix_tsc");
        return secours();
    }
    entree = open("/dev/input_agent", O_RDWR | O_CLOEXEC);
    if (entree < 0) {
        DIRE(ERROR, "/dev/input_agent : %s", strerror(errno));
        return secours();
    }
    vider_journaux();
    int r = initialiser(&reglages);
    if (r) {
        DIRE(ERROR, "thp_init : %d", r);
        return secours();
    }
    rappel(positions);
    DIRE(INFO, "prêt, sans port réseau");
    r = travailler();  // ne revient pas tant que le tactile fonctionne
    DIRE(ERROR, "le travail s'est arrêté : %d, relance", r);
    finir();
    return 1;
}
