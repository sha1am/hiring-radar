(() => {
  const button = document.getElementById('google-button')
  const status = document.getElementById('google-status')
  const signIn = window.google?.accounts?.id
  if (!signIn) {
    status.textContent = 'Google sign-in could not load. Check your connection and reload this page.'
    return
  }

  signIn.initialize({
    client_id: button.dataset.client,
    nonce: button.dataset.nonce,
    ux_mode: 'popup',
    auto_select: false,
    callback: ({ credential }) => {
      if (!credential) return
      status.textContent = 'Checking your account…'
      const form = document.createElement('form')
      form.method = 'post'
      form.action = '/login/google'
      const input = document.createElement('input')
      input.type = 'hidden'
      input.name = 'credential'
      input.value = credential
      form.append(input)
      document.body.append(form)
      form.submit()
    }
  })
  signIn.renderButton(button, {
    theme: 'outline', size: 'large', text: 'signin_with',
    width: Math.min(button.clientWidth, 380)
  })
  status.textContent = ''
})()
