Asegurar que el repositorio está limpio y sincronizado en main:
    Bash

    git add .
    git commit -m "feat: agrega nueva funcionalidad probada"
    git push origin main

    Reasignar la etiqueta de versión estable:
    Bash

    git tag -d stable                 # Borra el tag local viejo
    git tag stable                    # Apunta el tag a tu último commit en main
    git push origin :refs/tags/stable # Elimina el tag remoto anterior
    git push origin --tags            # Sube el nuevo tag 'stable' a GitHub

Resumen visual de tu flujo de trabajo

    git commit: Guarda los cambios en el historial de tu rama local (main).

    git push origin main: Sube tus commits al repositorio remoto en GitHub.

    git tag -d / git tag: Mueve el indicador o bandera `stable` exactamente al commit que acaba de pasar las pruebas.

    git push origin --tags: Notifica a GitHub (o a tus scripts de automatización/deploy) que ese commit específico es ahora la versión `stable`.

De esta forma, cualquier pipeline o usuario que clone o descargue el tag `stable` siempre obtendrá la versión probada más reciente de nanuk.