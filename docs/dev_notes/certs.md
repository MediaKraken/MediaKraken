find the pooched
sudo kubeadm certs check-expiration

run on all control to renew admin/api certs
sudo kubeadm certs renew all

one control nodes........ONE at a time......verify they back before moving to next one
sudo mv /etc/kubernetes/manifests/kube-apiserver.yaml /tmp/
sudo sleep 20
sudo mv /tmp/kube-apiserver.yaml /etc/kubernetes/manifests/

sudo mv /etc/kubernetes/manifests/kube-controller-manager.yaml /tmp/
sudo sleep 20
sudo mv /tmp/kube-controller-manager.yaml /etc/kubernetes/manifests/

sudo mv /etc/kubernetes/manifests/kube-scheduler.yaml /tmp/
sudo sleep 20
sudo mv /tmp/kube-scheduler.yaml /etc/kubernetes/manifests/

sudo mv /etc/kubernetes/manifests/etcd.yaml /tmp/
sudo sleep 20
sudo mv /tmp/etcd.yaml /etc/kubernetes/manifests/


mkdir -p $HOME/.kube
sudo cp /etc/kubernetes/admin.conf $HOME/.kube/config
sudo chown $(id -u):$(id -g) $HOME/.kube/config
chmod 600 $HOME/.kube/config

kubectl get pods -n kube-system


certificate embedded in the kubeconfig file for the admin to use and for kubeadm itself renewed
certificate for serving the Kubernetes API renewed
MISSING! certificate the apiserver uses to access etcd
certificate for the API server to connect to kubelet renewed
certificate embedded in the kubeconfig file for the controller manager to use renewed
MISSING! certificate for liveness probes to healthcheck etcd
MISSING! certificate for etcd nodes to communicate with each other
MISSING! certificate for serving etcd
certificate for the front proxy client renewed
certificate embedded in the kubeconfig file for the scheduler manager to use renewed
certificate embedded in the kubeconfig file for the super-admin renewed

Done renewing certificates. You must restart the kube-apiserver, kube-controller-manager, kube-scheduler and etcd, so that they can use the new certificates.





kubectl describe clusterissuer letsencrypt-cluster -n cert-manager

kubectl get certificate -A -n cert-manager

kubectl describe certificate <certificate-name> -n cert-manager

kubectl get orders,challenges -A

kubectl logs -n cert-manager deploy/cert-manager --tail=200



cmctl renew <certificate-name> -n cert-manager



kubectl describe challenge kubernetes-dashboard-certs-2-4286013329-1311853614 -n kubernetes-dashboard


dig TXT _acme-challenge.mkk8s.mediakraken.media


kubectl get challenges -A