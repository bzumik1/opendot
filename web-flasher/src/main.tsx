import { render } from 'preact'
import { hosts, startLanguage } from './host/index'
import { Root } from './ui/app'
import './ui/style.css'
import './ui/simple/simple.css'

const target = document.getElementById('app')
if (target) render(<Root hosts={hosts} language={startLanguage} />, target)
