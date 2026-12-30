// SPDX-License-Identifier: Apache-2.0
//! ares_orbites : aide au GPS (orbites prédites et heure) pour le modem. Remplace xtra-daemon.
//! Écrit d'après la description du protocole (notes/blobs_xtra_cahier.md), sans code repris de l'original.
//! Ne note jamais de position, de pays, d'opérateur, de zone d'antenne ni d'identifiant.

pub mod commandes;
pub mod etat;
pub mod hal;
pub mod http;
pub mod journal;
pub mod loc;
pub mod modem;
pub mod programme;
pub mod qrtr;
pub mod regie;
pub mod sntp;
pub mod systeme;
pub mod temps;
