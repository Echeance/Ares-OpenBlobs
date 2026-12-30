# ares_pd_mapper
Remplace `pd-mapper`. Répond au modem, au DSP audio et au kernel : « dans quel domaine tourne ce service ? » (QMI, service 64, message 0x21).

- Lit les fichiers `.jsn` du firmware, refuse ceux qui sont abîmés.
- **Comparé à l'original sur un RedMagic 10 Air : 20 questions, 20 réponses identiques octet par octet.** Le remplacement en service n'a pas encore été essayé.
- Essais : `cargo test`. Sur le téléphone : `ares_pd_mapper essai DOSSIER` tourne à côté de l'original, `ares_pd_mapper interroger NŒUD PORT SERVICE [DÉBUT]` pose la même question aux deux.
