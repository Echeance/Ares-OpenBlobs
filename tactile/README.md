# ares_tactile
Remplace `odm_tsc`, le lanceur du calcul tactile Goodix.

- Refuse à la bibliothèque tout accès réseau : l'original gardait un serveur de mise au point local ouvert.
- S'arrête au lieu de dormir pour toujours si le travail tactile s'interrompt ; `init` le relance, avec une pause croissante.
- **Le calcul des positions reste propriétaire** (`libgdix_*`), non fourni ici.
