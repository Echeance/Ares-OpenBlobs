// SPDX-License-Identifier: Apache-2.0
// Départs rapprochés du daemon tactile : au 4e en moins d'une minute, l'original prend la place.
#pragma once
#include <stdint.h>

#define DEPARTS 3
#define DEPARTS_FENETRE 60  // secondes

// t : les 3 départs précédents (0 = aucun), du plus ancien au plus récent. Y ajoute `maintenant`. Rend 1 s'ils sont tous
// à moins d'une minute. Un temps à venir (fichier d'un autre démarrage, ou abîmé) ne compte pas.
static inline int departs_rapproches(int64_t t[DEPARTS], int64_t maintenant) {
    int proches = 0;
    for (int i = 0; i < DEPARTS; i++)
        proches += t[i] > 0 && t[i] <= maintenant && maintenant - t[i] < DEPARTS_FENETRE;
    for (int i = 0; i + 1 < DEPARTS; i++) t[i] = t[i + 1];
    t[DEPARTS - 1] = maintenant;
    return proches == DEPARTS;
}
