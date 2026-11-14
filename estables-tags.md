Asegurar que el repositorio está limpio y sincronizado en main:
    Bash

    git add .
    git commit -m "feat: agrega nueva funcionalidad probada"
    git push origin main

    Reasignar la etiqueta de versión estable:
    Bash

    git tag -d estable                # Borra el tag local viejo
    git tag estable                   # Apunta el tag a tu último commit en main
    git push origin :refs/tags/estable # Elimina el tag remoto anterior
    git push origin --tags            # Sube el nuevo tag 'estable' a GitHub

Resumen visual de tu flujo de trabajo

    git commit: Guarda los cambios en el historial de tu rama local (main).

    git push origin main: Sube tus commits al repositorio remoto en GitHub.

    git tag -d / git tag: Mueve el indicador o bandera estable exactamente al commit que acaba de pasar las pruebas.

    git push origin --tags: Notifica a GitHub (o a tus scripts de automatización/deploy) que ese commit específico es ahora la versión estable.

De esta forma, cualquier pipeline o usuario que clone o descargue el tag estable siempre obtendrá la versión probada más reciente de nanuk.