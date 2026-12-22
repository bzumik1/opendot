import { render } from 'preact'
import { hosts } from './host/index'
import { Root } from './ui/app'
import './ui/style.css'

const target = document.getElementById('app')
if (target) render(<Root hosts={hosts} />, target)
