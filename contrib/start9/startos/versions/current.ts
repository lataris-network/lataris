import { IMPOSSIBLE, VersionInfo } from '@start9labs/start-sdk'

// 0.1.1 is the version of the Lataris release whose files the image holds; the number after the colon is this
// package's own revision (UPDATING.md).
export const current = VersionInfo.of({
  version: '0.1.1:0',
  releaseNotes: {
    en_US: 'A Lataris full node on the main network, with its block explorer.',
    es_ES: 'Un nodo completo de Lataris en la red principal, con su explorador de bloques.',
    de_DE: 'Ein Lataris-Vollknoten im Hauptnetz, mit seinem Block-Explorer.',
    pl_PL: 'Pełny węzeł Lataris w sieci głównej wraz z jego eksploratorem bloków.',
    fr_FR: "Un nœud complet Lataris sur le réseau principal, avec son explorateur de blocs.",
  },
  migrations: {
    up: async ({ effects }) => {},
    down: IMPOSSIBLE,
  },
})
