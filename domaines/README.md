# ares_domaines
Remplace `pd-mapper`. Répond au modem, au DSP audio et au noyau : « dans quel domaine tourne ce service ? » (QMI, service 64, message 0x21).

- Lit les fichiers `.jsn` du micrologiciel, refuse ceux qui sont abîmés.
- **Comparé à l'original sur un RedMagic 10 Air : 20 questions, 20 réponses identiques octet par octet.** Le remplacement en service n'a pas encore été essayé.
- Essais : `cargo test`. Sur le téléphone : `ares_domaines essai DOSSIER` tourne à côté de l'original, `ares_domaines interroger NŒUD PORT SERVICE [DÉBUT]` pose la même question aux deux.
