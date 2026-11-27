# Oruscribe Agente 0.8.7

Sin migración de datos. Backend: sin cambios.

## Cambios principales

- **Permisos más seguros:** la app abre en «Pedir permiso». Sin carpetas permitidas no carga herramientas locales, instrucciones, skills ni deshacer; una lista vacía de programas rechaza `bash`.
- **Conversaciones aisladas:** cada usuario y organización ve solo su historial. Los archivos antiguos se migran una sola vez; cambiar de organización o cerrar sesión ya no borra conversaciones.
- **Control de costes:** el despertar comparte su presupuesto restante con el turno. El agente corta antes de compactar, pedir, reintentar o delegar cuando no queda cupo y cuenta tokens de parciales y subagentes.
- **Publicación y recuperación:** no se permite saltar pruebas y el manifiesto exige firma Ed25519. Linux conserva la versión anterior, verifica la copia instalada y vuelve atrás si la actualización no arranca.
- **Interfaz y documentación:** dejan de prometer aprobación siempre, acceso local implícito o modo Autónomo por defecto.

## Compatibilidad y riesgos

- La migración de conversaciones antiguas mueve archivos sin reescribirlos y se detiene si detecta una colisión.
- Los ajustes antiguos sin un modo explícito pasan a «Pedir permiso».
- La actualización mantiene un binario `.old` en Linux como respaldo.
- **Windows 0.8.7 no tiene certificado Authenticode:** se publica por excepción explícita. El manifiesto sí está firmado con Ed25519 y los hashes se verifican; Windows puede mostrar editor desconocido y SmartScreen puede bloquear la instalación.
- **Linux requiere glibc 2.39 o más nueva** (Ubuntu 24.04 o superior). En Ubuntu 22.04 el instalador se detiene con un aviso claro en vez de instalar un binario que no arrancaría.
- Dependencias actualizadas: `url` 2.5.9, `cookie` 0.18.3 y `form_urlencoded` 1.2.3.
