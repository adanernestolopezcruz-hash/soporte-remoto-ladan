const toastLiveExample = document.getElementById('liveToast');
const toastBootstrap = bootstrap.Toast.getOrCreateInstance(toastLiveExample);
const toastMessage = document.getElementById('toastMessage');

function showToast(message, isError = false) {
    toastMessage.textContent = message;
    if (isError) {
        toastLiveExample.classList.remove('border-secondary');
        toastLiveExample.classList.add('border-danger');
    } else {
        toastLiveExample.classList.remove('border-danger');
        toastLiveExample.classList.add('border-secondary');
    }
    toastBootstrap.show();
}

function copyToClipboard(text) {
    if (!navigator.clipboard) {
        showToast('Tu navegador no soporta copiado automático', true);
        return;
    }
    navigator.clipboard.writeText(text).then(() => {
        showToast('¡Código copiado al portapapeles!');
    }).catch(() => {
        showToast('Error al copiar al portapapeles', true);
    });
}

const magneticBtn = document.getElementById('magnetic-btn');

if (magneticBtn && window.matchMedia('(pointer: fine)').matches) {
    magneticBtn.addEventListener('mousemove', (e) => {
        const rect = magneticBtn.getBoundingClientRect();
        const x = e.clientX - rect.left - rect.width / 2;
        const y = e.clientY - rect.top - rect.height / 2;
        const strength = 0.3;
        magneticBtn.style.transform = `translate(${x * strength}px, ${y * strength}px)`;
    });

    magneticBtn.addEventListener('mouseleave', () => {
        magneticBtn.style.transform = 'translate(0px, 0px)';
    });
}
