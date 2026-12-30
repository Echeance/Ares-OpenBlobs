<div align="center">

# ◈ Ares-OpenBlobs

**Open-source replacements for Snapdragon vendor blobs.**

Des vendor blobs de téléphones Snapdragon, réécrits en code ouvert.

`Rust` · `Android 17` · `Snapdragon 8 Gen 3` · `Apache-2.0`

</div>

Un téléphone Android contient des centaines de programmes sans code source. Ce dépôt en remplace, un par un, par du code qu'on peut lire, vérifier et corriger. Il est né dans la ROM Ares du RedMagic 10 Air (NX779J).

## Où on en est

| Dossier | Remplace | Rôle | Langage | État |
|---|---|---|---|---|
| [`tactile`](tactile) | `odm_tsc` | lance le calcul du tactile | C | **en service** ; le calcul Goodix reste fermé |
| [`domaines`](domaines) | `pd-mapper` | dit où tournent les services du modem et des DSP | Rust | mêmes réponses que l'original sur 20 questions ; pas encore essayé à sa place |
| [`orbites`](orbites) | `xtra-daemon` | télécharge l'aide au GPS | Rust | écrit, éteint par défaut ; essais GPS à faire |

Un seul téléphone a servi aux essais. Rien n'est garanti sur un autre modèle.

## Les règles

1. **Aucun fichier propriétaire ici**, ni code décompilé. On décrit ce que fait l'original, puis on écrit le nôtre.
2. **Comparer avant d'affirmer.** Un programme n'est dit équivalent qu'après comparaison avec l'original, sur un vrai téléphone.
3. **Essayer aussi les refus** : messages coupés, tailles absurdes, valeurs au hasard.
4. **Garder l'original en secours** tant que le nouveau n'a pas fait ses preuves.
5. **Espacer les relances**, pour ne jamais faire chauffer le téléphone en boucle.

## Utiliser un programme dans une ROM

1. Copier le dossier dans l'arbre Android : chacun a son `Android.bp`.
2. Ajouter le programme à `PRODUCT_PACKAGES`.
3. Adapter les exemples du dossier `integration/` (service `init`, règles SELinux) à son téléphone.
4. Garder une image de démarrage qui fonctionne avant tout essai.

## Ce qui restera fermé

Les micrologiciels signés (modem, TrustZone, DSP, Wi-Fi) : la puce vérifie la signature du fabricant.

---
Projet indépendant, sans lien avec Qualcomm, Goodix, Nubia ou ZTE. Les noms cités leur appartiennent.
